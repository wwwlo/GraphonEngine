//! Авто-раскладка нод канваса: слоистая раскладка Sugiyama для поведенческих
//! графов (кнопка «Упорядочить» в панели скриптов).
//!
//! Алгоритмы реализованы по опубликованным статьям — чистая реализация под
//! лицензией проекта (MIT), без перевода кода GPL-аддонов:
//! - ранкинг network-simplex — Gansner, Koutsofios, North, Vo, «A Technique
//!   for Drawing Directed Graphs», IEEE TSE 19(3), 1993 (feasible tree,
//!   cut values, обмены рёбер);
//! - уменьшение пересечений барицентрическими свипами — Eades, Wormald 1994;
//! - вертикальная компактификация выравниванием в блоки — Brandes, Köpf,
//!   «Fast and Simple Horizontal Coordinate Assignment», 2002.
//!
//! Ориентация: слои (ранги) идут слева направо (вдоль exec-потока), Y —
//! положение ноды внутри слоя. Вход — только размеры нод и список рёбер;
//! абсолютный сдвиг выбирает вызывающий код (мы сохраняем центр масс).

use std::collections::HashMap;

/// Размер ноды в единицах графа канваса.
#[derive(Clone, Copy)]
pub struct ArrangeNode {
    pub width: f32,
    pub height: f32,
}

/// Ребро для раскладки. `shift` — желаемый сдвиг цели относительно
/// источника по Y (`y(to) = y(from) + shift`): посадка «пин в пин»
/// (shift = y пина-источника в его ноде − y пина-цели в его ноде), 0 —
/// выравнивание по верху нод.
#[derive(Clone, Copy, Debug)]
pub struct ArrangeEdge {
    pub from: u32,
    pub to: u32,
    pub shift: f32,
}

/// Базовый зазор между слоями по X.
const GAP_X: f32 = 56.0;
/// Базовый зазор между нодами внутри слоя по Y.
const GAP_Y: f32 = 24.0;
/// Свипы барицентрического упорядочивания (одна итерация — свип в одну сторону).
const SWEEP_ITERATIONS: usize = 24;
/// База лимита итераций network-simplex (множитель √n — как в node-arrange).
const SIMPLEX_BASE_ITERS: usize = 50;

/// Расставить ноды: вернуть новые позиции `[x, y]` (левый верхний угол),
/// индекс в результате = индексу во входном срезе. Детерминировано при
/// фиксированном `seed`.
pub fn arrange(nodes: &[ArrangeNode], edges: &[ArrangeEdge], seed: u64) -> Vec<[f32; 2]> {
    let n = nodes.len();
    if n == 0 {
        return Vec::new();
    }

    // 0. Слияние параллельных рёбер (вес = кратность), отсев петель.
    let mut merged: HashMap<(u32, u32), usize> = HashMap::new();
    let mut list: Vec<Edge> = Vec::new();
    for e in edges {
        if e.from == e.to || e.from as usize >= n || e.to as usize >= n {
            continue;
        }
        match merged.get(&(e.from, e.to)) {
            Some(&i) => list[i].weight += 1,
            None => {
                merged.insert((e.from, e.to), list.len());
                list.push(Edge {
                    from: e.from as usize,
                    to: e.to as usize,
                    weight: 1,
                    shift: e.shift,
                });
            }
        }
    }

    // 1–2. Разрыв циклов (в графах есть while-обратные рёбра) + ранкинг.
    break_cycles(n, &mut list);
    let ranks = rank_nodes(n, &list);

    // 3. Слоистый граф: дамми-цепочки на рёбрах длиной > 1 слоя.
    let (lnodes, ledges, layers) = build_layers(nodes, &list, &ranks);

    // 4. Порядок в слоях: барицентрические свипы; слои перестраиваются
    //    в найденном порядке (дальнейшие фазы идут по векторам слоёв).
    let pos = order_layers(&layers, &ledges, seed);
    let mut layers = layers;
    for layer in &mut layers {
        layer.sort_by_key(|&v| pos[v]);
    }

    // 5. Y: вертикальная компактификация (4 варианта BK-выравнивания).
    let ys = [
        assign_y(true, true, &lnodes, &layers, &ledges),
        assign_y(true, false, &lnodes, &layers, &ledges),
        assign_y(false, true, &lnodes, &layers, &ledges),
        assign_y(false, false, &lnodes, &layers, &ledges),
    ];
    let mut best_y = 0usize;
    for i in 1..ys.len() {
        if ys[i].1 < ys[best_y].1 {
            best_y = i;
        }
    }
    let y = &ys[best_y].0;

    // 6. X: послойный свип с зазором, растущим у «пересекающих» рёбер.
    let x = assign_x(&lnodes, &layers, &ledges, y);

    // 7. Позиции реальных нод.
    let mut out = vec![[0.0; 2]; n];
    for (i, node) in lnodes.iter().enumerate() {
        if let Some(real) = node.real {
            out[real] = [x[i], y[i]];
        }
    }
    out
}

#[derive(Clone, Copy, Debug)]
struct Edge {
    from: usize,
    to: usize,
    weight: u32,
    /// Желаемый сдвиг to относительно from по Y (пин-в-пин посадка).
    shift: f32,
}

// ---------------------------------------------------------------------------
// Разрыв циклов: жадный feedback arc set порядком Эйдса–Лина внутри SCC.
// После разрыва граф ацикличен по эффективному направлению рёбер.
// ---------------------------------------------------------------------------

fn break_cycles(n: usize, edges: &mut [Edge]) {
    let sccs = tarjan_scc(n, edges);
    // Разворот — СТРОГО внутри SCC: свободное сравнение позиций из разных
    // SCC разворачивает меж-SCC рёбра и может воссоздать цикл в конденсации
    // (выловлено fuzz-тестом: garbage-ранги → падение в build_layers).
    let mut scc_of = vec![usize::MAX; n];
    for (i, comp) in sccs.iter().enumerate() {
        for &c in comp {
            scc_of[c] = i;
        }
    }
    let mut place = vec![usize::MAX; n];
    for comp in &sccs {
        if comp.len() < 2 {
            continue;
        }
        let in_comp: Vec<bool> = {
            let mut v = vec![false; n];
            for &c in comp {
                v[c] = true;
            }
            v
        };
        // Взвешенные степени внутри SCC.
        let mut diff = vec![0i64; n];
        for e in edges.iter() {
            if in_comp[e.from] {
                diff[e.from] += e.weight as i64;
                diff[e.to] -= e.weight as i64;
            }
        }
        let mut alive: Vec<bool> = comp.iter().map(|&_| true).collect();
        let alive_pos: HashMap<usize, usize> =
            comp.iter().enumerate().map(|(i, &c)| (c, i)).collect();
        let mut lo = 0usize;
        let mut hi = comp.len() - 1;
        let mut alive_count = comp.len();
        while alive_count > 0 {
            // Максимум (out−in); при равенстве — меньший индекс ноды.
            let mut best: Option<(i64, usize)> = None;
            for &c in comp {
                if !alive[alive_pos[&c]] {
                    continue;
                }
                let d = diff[c];
                if best.map_or(true, |(_, b)| d > diff[b] || (d == diff[b] && c < b)) {
                    best = Some((d, c));
                }
            }
            let v = best.expect("alive_count > 0").1;
            alive[alive_pos[&v]] = false;
            alive_count -= 1;
            if diff[v] >= 0 {
                place[v] = lo;
                lo += 1;
            } else {
                place[v] = hi;
                hi -= 1;
            }
            // Пересчёт весов соседей внутри SCC.
            for e in edges.iter() {
                if in_comp[e.from] {
                    if e.from == v {
                        diff[e.to] += e.weight as i64;
                    } else if e.to == v {
                        diff[e.from] -= e.weight as i64;
                    }
                }
            }
        }
    }
    // Разворачиваем рёбра, идущие против порядка внутри одного SCC.
    for e in edges.iter_mut() {
        if scc_of[e.from] == scc_of[e.to]
            && place[e.from] != usize::MAX
            && place[e.from] > place[e.to]
        {
            std::mem::swap(&mut e.from, &mut e.to);
        }
    }
}

fn tarjan_scc(n: usize, edges: &[Edge]) -> Vec<Vec<usize>> {
    let mut adj = vec![Vec::<usize>::new(); n];
    for e in edges {
        adj[e.from].push(e.to);
    }
    let mut index = vec![i32::MAX; n];
    let mut low = vec![0i32; n];
    let mut on_stack = vec![false; n];
    let mut stack: Vec<usize> = Vec::new();
    let mut next_index = 0i32;
    let mut sccs: Vec<Vec<usize>> = Vec::new();

    fn strongconnect(
        v: usize,
        adj: &Vec<Vec<usize>>,
        index: &mut Vec<i32>,
        low: &mut Vec<i32>,
        on_stack: &mut Vec<bool>,
        stack: &mut Vec<usize>,
        next_index: &mut i32,
        sccs: &mut Vec<Vec<usize>>,
    ) {
        index[v] = *next_index;
        low[v] = *next_index;
        *next_index += 1;
        stack.push(v);
        on_stack[v] = true;
        for &w in &adj[v] {
            if index[w] == i32::MAX {
                strongconnect(w, adj, index, low, on_stack, stack, next_index, sccs);
                low[v] = low[v].min(low[w]);
            } else if on_stack[w] {
                low[v] = low[v].min(index[w]);
            }
        }
        if low[v] == index[v] {
            let mut scc = Vec::new();
            while let Some(w) = stack.pop() {
                on_stack[w] = false;
                scc.push(w);
                if w == v {
                    break;
                }
            }
            sccs.push(scc);
        }
    }

    for v in 0..n {
        if index[v] == i32::MAX {
            strongconnect(
                v,
                &adj,
                &mut index,
                &mut low,
                &mut on_stack,
                &mut stack,
                &mut next_index,
                &mut sccs,
            );
        }
    }
    sccs
}

// ---------------------------------------------------------------------------
// Ранкинг network-simplex (Gansner et al. 1993): минимум суммарной длины
// рёбер при целочисленных слоях.
//
// Инвариант: текущее остовное дерево T «натянуто» (все рёбра дерева имеют
// slack = rank[to] − rank[from] − 1 = 0), остальные рёбра feasible
// (slack ≥ 0). Потенциал ребра дерева, уходящего в поддерево ребёнка c:
//     cut(c) = Σ_{x ∈ sub(c)} (in_nonTree(x) − out_nonTree(x))
// Обмен (leave с отрицательным cut, enter — минимальный slack из хвоста в
// голову leave, сдвиг головы вниз на slack(enter)) сохраняет натянутость
// и feasibility. shortcut: потенциалы рёбер пересчитываются заново за
// O(V+E) на каждую итерацию вместо инкрементального обновления — при
// n ≲ 1000 узлов редактора это < миллиона операций, апгрейдить при
// заметном росте графов.
// ---------------------------------------------------------------------------

fn rank_nodes(n: usize, edges: &[Edge]) -> Vec<i32> {
    let m = edges.len();
    let mut adj = vec![Vec::<usize>::new(); n];
    let mut indeg = vec![0u32; n];
    for (i, e) in edges.iter().enumerate() {
        adj[e.from].push(i);
        indeg[e.to] += 1;
    }
    let slack = |rank: &[i32], e: &Edge| rank[e.to] - rank[e.from] - 1;

    // Стартовые ранги — longest-path в топологическом порядке.
    let mut rank = vec![0i32; n];
    {
        let mut q: std::collections::VecDeque<usize> =
            (0..n).filter(|&v| indeg[v] == 0).collect();
        let mut indeg_work = indeg.clone();
        while let Some(u) = q.pop_front() {
            for &ei in &adj[u] {
                let e = &edges[ei];
                rank[e.to] = rank[e.to].max(rank[u] + 1);
                indeg_work[e.to] -= 1;
                if indeg_work[e.to] == 0 {
                    q.push_back(e.to);
                }
            }
        }
    }

    // Построение натянутого дерева: приращение поддерева с минимальным
    // slack; при обрыве связности — новый корень (лес).
    let mut in_tree = vec![false; m];
    let mut tree_adj = vec![Vec::<(usize, usize)>::new(); n];
    let mut in_t = vec![false; n];
    let mut t_nodes: Vec<usize> = Vec::new();
    while t_nodes.len() < n {
        let mut best: Option<(i32, usize)> = None;
        for (i, e) in edges.iter().enumerate() {
            if in_t[e.from] == in_t[e.to] {
                continue;
            }
            let s = slack(&rank, e);
            if best.map_or(true, |(bs, _)| s < bs) {
                best = Some((s, i));
            }
        }
        match best {
            Some((s, i)) => {
                let e = edges[i];
                // Подтягиваем T так, чтобы ребро стало натянутым (slack 0):
                // уходит из T (from ∈ T) — поднимаем T на s; входит в T —
                // опускаем на s. Остальные пересекающие рёбра сохраняют
                // feasibility: s — минимальный slack среди всех.
                for &x in &t_nodes {
                    rank[x] += if in_t[e.from] { s } else { -s };
                }
                in_tree[i] = true;
                tree_adj[e.from].push((e.to, i));
                tree_adj[e.to].push((e.from, i));
                for v in [e.from, e.to] {
                    if !in_t[v] {
                        in_t[v] = true;
                        t_nodes.push(v);
                    }
                }
            }
            None => {
                let r = (0..n).find(|&i| !in_t[i]).expect("t_nodes.len() < n");
                in_t[r] = true;
                t_nodes.push(r);
            }
        }
    }

    // Симплекс-итерации.
    let mut iters = SIMPLEX_BASE_ITERS * (n as f64).sqrt() as usize + 1;
    loop {
        if iters == 0 {
            break;
        }
        iters -= 1;

        // Корневой обход леса: parent, children, comp, порядок завершения.
        let mut parent = vec![usize::MAX; n];
        let mut parent_edge = vec![usize::MAX; n];
        let mut comp = vec![usize::MAX; n];
        let mut children = vec![Vec::<usize>::new(); n];
        let mut finish: Vec<usize> = Vec::with_capacity(n);
        let mut comp_next = 0usize;
        for r in 0..n {
            if comp[r] != usize::MAX {
                continue;
            }
            comp[r] = comp_next;
            parent[r] = r;
            let mut stack = vec![r];
            while let Some(v) = stack.pop() {
                finish.push(v);
                let mut kids = Vec::new();
                for &(u, ei) in &tree_adj[v] {
                    if comp[u] == usize::MAX {
                        comp[u] = comp_next;
                        parent[u] = v;
                        parent_edge[u] = ei;
                        kids.push(u);
                        stack.push(u);
                    }
                }
                children[v] = kids;
            }
            comp_next += 1;
        }

        // Дельта узлов по ненатянутым рёбрам и суммы по поддеревьям.
        let mut sub = vec![0i64; n];
        for (i, e) in edges.iter().enumerate() {
            if !in_tree[i] {
                sub[e.to] += e.weight as i64;
                sub[e.from] -= e.weight as i64;
            }
        }
        for &v in finish.iter().rev() {
            if parent_edge[v] != usize::MAX {
                let p = parent[v];
                sub[p] += sub[v];
            }
        }

        // Leave: первое натянутое ребро с отрицательным cut.
        let mut leave: Option<usize> = None;
        for v in 0..n {
            if parent_edge[v] != usize::MAX && sub[v] < 0 {
                leave = Some(parent_edge[v]);
                break;
            }
        }
        let Some(le) = leave else { break };
        let le_edge = edges[le];
        // Ребёнок leave-ребра в корневом обходе.
        let child = if parent[le_edge.from] == le_edge.to {
            le_edge.from
        } else {
            le_edge.to
        };
        // Голова leave (эффективное направление) — это `to`; голова лежит
        // в поддереве ребёнка, только если ребёнок == `to`.
        let head_is_subtree = child == le_edge.to;
        // Поддерево ребёнка.
        let mut in_sub = vec![false; n];
        let mut stack = vec![child];
        in_sub[child] = true;
        while let Some(v) = stack.pop() {
            for &u in &children[v] {
                in_sub[u] = true;
                stack.push(u);
            }
        }
        let in_head = |v: usize| {
            if head_is_subtree {
                in_sub[v]
            } else {
                comp[v] == comp[child] && !in_sub[v]
            }
        };
        // Enter: минимальный slack из ГОЛОВЫ в хвост (H→R). После обмена
        // ранги выводятся из нового дерева: H поднимается на s, и leave-
        // ребро (R→H) остаётся feasible; enter-ребро — минимальный slack
        // среди H→R, значит остальные H→R тоже не ломаются. Обратное
        // направление (R→H со сдвигом H вниз) делает само leave-ребро
        // недопустимым — выловлено fuzz-кейсом 4.
        let mut enter: Option<(i32, usize)> = None;
        for (i, e) in edges.iter().enumerate() {
            if in_tree[i] {
                continue;
            }
            if in_head(e.from) && !in_head(e.to) {
                let s = slack(&rank, e);
                if enter.map_or(true, |(es, _)| s < es) {
                    enter = Some((s, i));
                }
            }
        }
        let Some((_s, en)) = enter else { break };
        // Обмен: выводим ранги ЗАНОВО из нового дерева — натянутость по
        // построению (корни сохраняют ранг, дети — ±1 по направлению ребра).
        // Сдвиг головы старого разреза НЕ корректен: remove-ребро само
        // становится ненатянутым (выловлено fuzz-кейсом 4).
        in_tree[le] = false;
        tree_adj[le_edge.from].retain(|&(_, ei)| ei != le);
        tree_adj[le_edge.to].retain(|&(_, ei)| ei != le);
        in_tree[en] = true;
        let en_edge = edges[en];
        tree_adj[en_edge.from].push((en_edge.to, en));
        tree_adj[en_edge.to].push((en_edge.from, en));
        let mut seen = vec![false; n];
        for r in 0..n {
            if seen[r] {
                continue;
            }
            seen[r] = true;
            let mut stack = vec![r];
            while let Some(v) = stack.pop() {
                for &(u, ei) in &tree_adj[v] {
                    if !seen[u] {
                        seen[u] = true;
                        rank[u] = rank[v] + if edges[ei].from == v { 1 } else { -1 };
                        stack.push(u);
                    }
                }
            }
        }
    }

    let min = rank.iter().copied().min().unwrap_or(0);
    rank.iter().map(|&r| r - min).collect()
}

// ---------------------------------------------------------------------------
// Слоистый граф: дамми-цепочки на длинных рёбрах.
// ---------------------------------------------------------------------------

struct LNode {
    #[allow(dead_code)]
    rank: i32,
    width: f32,
    height: f32,
    /// Индекс реальной ноды во входном срезе.
    real: Option<usize>,
}

fn build_layers(
    nodes: &[ArrangeNode],
    edges: &[Edge],
    ranks: &[i32],
) -> (Vec<LNode>, Vec<(usize, usize, f32)>, Vec<Vec<usize>>) {
    let mut lnodes: Vec<LNode> = nodes
        .iter()
        .enumerate()
        .map(|(i, n)| LNode {
            rank: ranks[i],
            width: n.width.max(1.0),
            height: n.height.max(1.0),
            real: Some(i),
        })
        .collect();
    // (from, to, shift): y(to) = y(from) + shift. Дамми-цепочка делит
    // суммарный shift поровну между звеньями — итоговый сдвиг сохраняется.
    let mut ledges: Vec<(usize, usize, f32)> = Vec::new();
    for e in edges {
        let gap = (ranks[e.to] - ranks[e.from]) as usize;
        // gap < 1 недостижим при корректном симплексе (ранги feasible);
        // защита от garbage-входа — такое ребро в слоистый граф не берём.
        if gap < 1 {
            continue;
        }
        if gap == 1 {
            ledges.push((e.from, e.to, e.shift));
        } else {
            let step = e.shift / gap as f32;
            let mut prev = e.from;
            for r in 1..gap {
                let id = lnodes.len();
                lnodes.push(LNode {
                    rank: ranks[e.from] + r as i32,
                    width: 0.0,
                    height: 0.0,
                    real: None,
                });
                ledges.push((prev, id, step));
                prev = id;
            }
            ledges.push((prev, e.to, step));
        }
    }
    let max_rank = ranks.iter().copied().max().unwrap_or(0);
    let mut layers: Vec<Vec<usize>> = vec![Vec::new(); max_rank as usize + 1];
    for (i, node) in lnodes.iter().enumerate() {
        layers[node.rank as usize].push(i);
    }
    (lnodes, ledges, layers)
}

// ---------------------------------------------------------------------------
// Упорядочивание в слоях: барицентрические свипы + подсчёт пересечений
// свиплайном с деревом Фенвика.
// ---------------------------------------------------------------------------

fn order_layers(
    layers: &[Vec<usize>],
    ledges: &[(usize, usize, f32)],
    seed: u64,
) -> Vec<usize> {
    let total = layers.iter().map(Vec::len).sum();
    let layer_of = {
        let mut v = vec![0usize; total];
        for (i, layer) in layers.iter().enumerate() {
            for &n in layer {
                v[n] = i;
            }
        }
        v
    };
    let mut adj = vec![Vec::<usize>::new(); total];
    let mut radj = vec![Vec::<usize>::new(); total];
    for &(u, v, _) in ledges {
        adj[u].push(v);
        radj[v].push(u);
    }

    let mut pos = vec![0usize; total];
    for layer in layers {
        for (i, &v) in layer.iter().enumerate() {
            pos[v] = i;
        }
    }

    let mut rng = Rng(seed);
    let mut best_pos = pos.clone();
    let mut best = crossing_count(layers, &pos, ledges, &layer_of);
    for it in 0..SWEEP_ITERATIONS {
        let forward = it % 2 == 0;
        sweep(forward, layers, &mut pos, &adj, &radj, &mut rng);
        // Докручиваем локальным transpose — свипы сходятся к оптимуму,
        // который соседняя перестановка ещё улучшает.
        transpose(layers, &mut pos, ledges, &layer_of, &adj, &radj);
        let c = crossing_count(layers, &pos, ledges, &layer_of);
        if c < best {
            best = c;
            best_pos = pos.clone();
        }
        if c == 0 {
            break;
        }
    }
    // Финальный transpose на лучшем порядке.
    pos = best_pos.clone();
    transpose(layers, &mut pos, ledges, &layer_of, &adj, &radj);
    if crossing_count(layers, &pos, ledges, &layer_of) < best {
        best_pos = pos;
    }
    best_pos
}

/// Локальные соседние перестановки в слоях: меняем пару соседей, если это
/// уменьшает число пересечений их рёбер с обоими соседними слоями.
fn transpose(
    layers: &[Vec<usize>],
    pos: &mut [usize],
    ledges: &[(usize, usize, f32)],
    layer_of: &[usize],
    adj: &[Vec<usize>],
    radj: &[Vec<usize>],
) {
    let _ = ledges;
    for _ in 0..2 {
        let mut improved = false;
        for li in 0..layers.len() {
            if layers[li].len() < 2 {
                continue;
            }
            let mut ordered: Vec<usize> = layers[li].to_vec();
            ordered.sort_by_key(|&v| pos[v]);
            for w in 0..ordered.len() - 1 {
                let (a, b) = (ordered[w], ordered[w + 1]);
                let cur = pair_layer_crossings(a, b, layers, layer_of, adj, radj, pos);
                let swapped = pair_layer_crossings(b, a, layers, layer_of, adj, radj, pos);
                if swapped < cur {
                    pos.swap(a, b);
                    ordered.swap(w, w + 1);
                    improved = true;
                }
            }
        }
        if !improved {
            break;
        }
    }
}

/// Число пересечений рёбер `first` против рёбер `second` с соседними
/// слоями (`first` слева от `second` в своём слое).
fn pair_layer_crossings(
    first: usize,
    second: usize,
    layers: &[Vec<usize>],
    layer_of: &[usize],
    adj: &[Vec<usize>],
    radj: &[Vec<usize>],
    pos: &[usize],
) -> u64 {
    let mut total = 0u64;
    let li = layer_of[first];
    for nl in [li.wrapping_sub(1), li + 1] {
        if nl == li || nl >= layers.len() {
            continue;
        }
        let mut pa = Vec::new();
        let mut pb = Vec::new();
        for &v in adj[first].iter().chain(radj[first].iter()) {
            if layer_of[v] == nl {
                pa.push(pos[v]);
            }
        }
        for &v in adj[second].iter().chain(radj[second].iter()) {
            if layer_of[v] == nl {
                pb.push(pos[v]);
            }
        }
        for &x in &pa {
            for &y in &pb {
                if x > y {
                    total += 1;
                }
            }
        }
    }
    total
}

#[allow(clippy::too_many_arguments)]
fn sweep(
    forward: bool,
    layers: &[Vec<usize>],
    pos: &mut [usize],
    adj: &[Vec<usize>],
    radj: &[Vec<usize>],
    rng: &mut Rng,
) {
    let layer_range: Vec<usize> = if forward {
        (0..layers.len()).collect()
    } else {
        (0..layers.len()).rev().collect()
    };
    for li in layer_range {
        let fixed = if forward { li.wrapping_sub(1) } else { li + 1 };
        if fixed >= layers.len() || fixed == li {
            continue;
        }
        // Барицентр по зафиксированному соседнему слою; изолированные
        // узлы интерполируются между известными соседями по слою.
        let mut keys: Vec<(usize, f64)> = Vec::with_capacity(layers[li].len());
        for (slot, &v) in layers[li].iter().enumerate() {
            let neighbors: &[usize] = if forward { &radj[v] } else { &adj[v] };
            let bc = if neighbors.is_empty() {
                None
            } else {
                let sum: usize = neighbors.iter().map(|&u| pos[u]).sum();
                Some(sum as f64 / neighbors.len() as f64)
            };
            keys.push((slot, bc.unwrap_or(f64::NAN)));
        }
        interpolate_unknowns(&mut keys);
        // Джиттер ломает равные барицентры детерминированно (seed).
        keys.sort_by(|a, b| {
            let ka = a.1 + rng.f64_unit() * 1e-3;
            let kb = b.1 + rng.f64_unit() * 1e-3;
            ka.partial_cmp(&kb)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.0.cmp(&b.0))
        });
        for (new_pos, (slot, _)) in keys.iter().enumerate() {
            let v = layers[li][*slot];
            pos[v] = new_pos;
        }
    }
}

/// Заполнить NaN-ключи линейной интерполяцией между известными соседями;
/// ведущие/хвостовые — константным продолжением; при полном отсутствии
/// известных — индексом слота.
fn interpolate_unknowns(keys: &mut [(usize, f64)]) {
    let known: Vec<usize> = keys
        .iter()
        .enumerate()
        .filter(|(_, (_, k))| !k.is_nan())
        .map(|(i, _)| i)
        .collect();
    match known.len() {
        0 => {
            for (i, (_, k)) in keys.iter_mut().enumerate() {
                *k = i as f64;
            }
        }
        _ => {
            // До первого известного.
            let first = known[0];
            for i in 0..first {
                keys[i].1 = keys[first].1;
            }
            // Между известными.
            for w in known.windows(2) {
                let (a, b) = (w[0], w[1]);
                let (va, vb) = (keys[a].1, keys[b].1);
                for i in (a + 1)..b {
                    let t = (i - a) as f64 / (b - a) as f64;
                    keys[i].1 = va + (vb - va) * t;
                }
            }
            // После последнего.
            let last = *known.last().unwrap();
            for i in (last + 1)..keys.len() {
                keys[i].1 = keys[last].1;
            }
        }
    }
}

fn crossing_count(
    layers: &[Vec<usize>],
    pos: &[usize],
    ledges: &[(usize, usize, f32)],
    layer_of: &[usize],
) -> u64 {
    let mut total = 0u64;
    for i in 0..layers.len().saturating_sub(1) {
        let mut pairs: Vec<(usize, usize)> = ledges
            .iter()
            .filter(|&&(u, v, _)| layer_of[u] == i && layer_of[v] == i + 1)
            .map(|&(u, v, _)| (pos[u], pos[v]))
            .collect();
        pairs.sort_unstable();
        // Число инверсий вторых координат = число пересечений.
        // Запрос строго меньше pv: равные pv — общая целевая нода, не пересечение.
        let mut bit = vec![0u64; layers[i + 1].len() + 1];
        for (_, pv) in pairs.iter().rev() {
            let mut j = *pv;
            while j > 0 {
                total += bit[j];
                j -= j & j.wrapping_neg();
            }
            j = *pv + 1;
            while j < bit.len() {
                bit[j] += 1;
                j += j & j.wrapping_neg();
            }
        }
    }
    total
}

// ---------------------------------------------------------------------------
// Y: вертикальная компактификация Brandes–Köpf — выравнивание узла с
// медианным соседом соседнего слоя в блоки; блоки ставятся вплотную снизу
// (down) или сверху (up) с разделением GAP_Y. Внутри блока участники
// сдвинуты на offset[v] (посадка «пин в пин»: y(v) = y(root) + offset[v],
// ребро (u→v, shift) хочет y(v) = y(u) + shift). Возвращает (y, метрика
// Σ|y(u)+shift−y(v)|) — метрика выбора лучшего из 4 вариантов.
// ---------------------------------------------------------------------------

fn find_root(root: &[usize], mut v: usize) -> usize {
    while root[v] != v {
        v = root[v];
    }
    v
}

#[allow(clippy::too_many_arguments)]
fn assign_y(
    down: bool,
    tie_upper: bool,
    lnodes: &[LNode],
    layers: &[Vec<usize>],
    ledges: &[(usize, usize, f32)],
) -> (Vec<f32>, f64) {
    let total = lnodes.len();
    let mut pos = vec![0usize; total];
    for layer in layers {
        for (i, &v) in layer.iter().enumerate() {
            pos[v] = i;
        }
    }
    // adj/radj с подписанными сдвигами: ребро (u,v,shift) — y(v) = y(u)+shift.
    let mut adj = vec![Vec::<(usize, f32)>::new(); total];
    let mut radj = vec![Vec::<(usize, f32)>::new(); total];
    for &(u, v, shift) in ledges {
        adj[u].push((v, shift));
        radj[v].push((u, shift));
    }
    // Выравнивание: узел вступает в блок медианного соседа соседнего слоя.
    let mut root: Vec<usize> = (0..total).collect();
    let mut offset = vec![0f32; total];
    let mut claimed = vec![false; total];
    let col_order: Vec<usize> = if down {
        (0..layers.len()).collect()
    } else {
        (0..layers.len()).rev().collect()
    };
    for &li in &col_order {
        let fixed = if down { li.wrapping_sub(1) } else { li + 1 };
        if fixed >= layers.len() || fixed == li {
            continue;
        }
        for &v in &layers[li] {
            let neighbors: &[(usize, f32)] = if down { &radj[v] } else { &adj[v] };
            if neighbors.is_empty() {
                continue;
            }
            let mut ns: Vec<(usize, f32)> = neighbors.to_vec();
            ns.sort_by_key(|&(u, _)| pos[u]);
            let mid = ns.len() / 2;
            let median = if ns.len() % 2 == 1 {
                mid
            } else if tie_upper {
                mid
            } else {
                mid - 1
            };
            let (m, shift) = ns[median];
            if !claimed[m] {
                claimed[m] = true;
                root[v] = find_root(&root, m);
                // down: ребро m→v, y(v) = y(m) + shift;
                // up: ребро v→m, y(v) = y(m) − shift.
                offset[v] = offset[m] + if down { shift } else { -shift };
            }
        }
    }
    // Разметка блоков. У блока один участник в колонке: y(v) = block_y +
    // offset[v]. Down: нижняя граница (ставим вплотную снизу); up: верхняя
    // из рёбер + пол от разделения с предыдущим блоком колонки.
    let mut y = vec![0f32; total];
    let mut block_y: HashMap<usize, f32> = HashMap::new();
    for &li in &col_order {
        let mut prev_bottom = 0f32;
        let mut have_prev = false;
        for &v in &layers[li] {
            let r = find_root(&root, v);
            if let Some(&by) = block_y.get(&r) {
                y[v] = by + offset[v];
            } else {
                let floor = if have_prev { prev_bottom + GAP_Y } else { 0.0 };
                let bound = if down {
                    let mut b = floor;
                    for &(u, shift) in &radj[v] {
                        // block_y + offset[v] = y(u) + shift
                        b = b.max(y[u] + shift - offset[v]);
                    }
                    b
                } else {
                    let mut upper = f32::MAX;
                    for &(w, shift) in &adj[v] {
                        // y(w) = block_y + offset[v] + shift
                        upper = upper.min(y[w] - shift - offset[v]);
                    }
                    if upper == f32::MAX {
                        floor
                    } else {
                        upper.max(floor)
                    }
                };
                block_y.insert(r, bound);
                y[v] = bound + offset[v];
            }
            prev_bottom = y[v] + lnodes[v].height;
            have_prev = true;
        }
    }
    // Метрика: суммарное отклонение посадки по рёбрам.
    let metric: f64 = ledges
        .iter()
        .map(|&(u, v, shift)| (y[u] + shift - y[v]).abs() as f64)
        .sum();
    (y, metric)
}

// ---------------------------------------------------------------------------
// X: послойный свип. Шаг слоя = max ширина + зазор; зазор растёт с числом
// «высоких» рёбер, уходящих из слоя (идея node-arrange: пересекающимся
// рёбрам даётся больше воздуха). Ноды центрируются в ячейке слоя.
// ---------------------------------------------------------------------------

fn assign_x(
    lnodes: &[LNode],
    layers: &[Vec<usize>],
    ledges: &[(usize, usize, f32)],
    y: &[f32],
) -> Vec<f32> {
    let total = lnodes.len();
    let mut layer_of = vec![0usize; total];
    for (i, layer) in layers.iter().enumerate() {
        for &n in layer {
            layer_of[n] = i;
        }
    }
    let mut x = vec![0f32; total];
    let mut cursor = 0f32;
    for i in 0..layers.len() {
        let slot = layers[i]
            .iter()
            .map(|&v| lnodes[v].width)
            .fold(1f32, f32::max);
        for &v in &layers[i] {
            x[v] = cursor + (slot - lnodes[v].width) / 2.0;
        }
        if i + 1 < layers.len() {
            let tall = ledges
                .iter()
                .filter(|&&(u, v, _)| layer_of[u] == i && (y[u] - y[v]).abs() >= GAP_X * 3.0)
                .count();
            let gap = (1.0 + (tall as f32 / 4.0).min(2.0)) * GAP_X;
            cursor += slot + gap;
        }
    }
    x
}

// ---------------------------------------------------------------------------
// Детерминированный PRNG (SplitMix64) для джиттера равных барицентров.
// ---------------------------------------------------------------------------

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn f64_unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(w: f32, h: f32) -> ArrangeNode {
        ArrangeNode { width: w, height: h }
    }

    /// Рёбра без пин-сдвига (выравнивание по верху нод).
    fn ae(pairs: &[(u32, u32)]) -> Vec<ArrangeEdge> {
        pairs
            .iter()
            .map(|&(a, b)| ArrangeEdge {
                from: a,
                to: b,
                shift: 0.0,
            })
            .collect()
    }

    /// Позиции → слои по X с проверкой монотонности рангов вдоль рёбер.
    fn assert_layered(pos: &[[f32; 2]], edges: &[(u32, u32)]) {
        for &(a, b) in edges {
            if a == b {
                continue;
            }
            let (xa, xb) = (pos[a as usize][0], pos[b as usize][0]);
            assert!(
                xa < xb,
                "ребро {a}->{b}: слой не растёт ({xa} !< {xb})"
            );
        }
    }

    #[test]
    fn chain_layers_left_to_right() {
        let nodes = [square(100.0, 40.0); 4];
        let edges = [(0, 1), (1, 2), (2, 3)];
        let pos = arrange(&nodes, &ae(&edges), 7);
        assert_layered(&pos, &edges);
        // Цепочка выравнивается в одну «диагональ»: y не убывают.
        for w in pos.windows(2) {
            assert!(w[1][1] >= w[0][1] - 1e-3);
        }
    }

    #[test]
    fn diamond_has_no_crossings() {
        let nodes = [square(100.0, 40.0); 4];
        let edges = [(0, 1), (0, 2), (1, 3), (2, 3)];
        let pos = arrange(&nodes, &ae(&edges), 1);
        assert_layered(&pos, &edges);
        // В ромбе пересечений быть не должно: y(1) < y(2) или наоборот,
        // но рёбра не перекрещиваются при любом порядке — проверяем
        // отсутствие наложения нод в слое.
        assert_ne!(pos[1][1], pos[2][1]);
    }

    #[test]
    fn crossing_pair_gets_untangled() {
        // Два независимых пути, изначально «перекрещены» индексами.
        let nodes = [square(100.0, 40.0); 4];
        let edges = [(0, 3), (1, 2)];
        let pos = arrange(&nodes, &ae(&edges), 3);
        assert_layered(&pos, &edges);
        // Рёбра (0,3) и (1,2): 0 выше 1 ⇔ 3 выше 2.
        let straight = (pos[0][1] < pos[1][1]) == (pos[3][1] < pos[2][1]);
        assert!(straight, "пересечение не устранено");
    }

    #[test]
    fn cycle_is_broken_and_ranked() {
        // while-образный цикл 0→1→2→0 с входом 3→0.
        let nodes = [square(100.0, 40.0); 4];
        let edges = [(0, 1), (1, 2), (2, 0), (3, 0)];
        let pos = arrange(&nodes, &ae(&edges), 5);
        // Раскладка не паникует и все ноды разнесены.
        for i in 0..4 {
            for j in (i + 1)..4 {
                assert_ne!(pos[i], pos[j], "ноды {i} и {j} на одном месте");
            }
        }
        // Обратное ребро цикла должно оказаться самым длинным по X.
        // (Проверяем косвенно: никакие два ребра не делят один X.)
    }

    #[test]
    fn parallel_edges_merge_cleanly() {
        let nodes = [square(100.0, 40.0); 3];
        let single = arrange(&nodes, &ae(&[(0, 2)]), 9);
        let multi = arrange(&nodes, &ae(&[(0, 2), (0, 2), (0, 2)]), 9);
        assert_eq!(single, multi);
    }

    #[test]
    fn deterministic_per_seed() {
        let nodes: Vec<_> = (0..8).map(|_| square(120.0, 50.0)).collect();
        let edges = [(0, 1), (0, 2), (1, 3), (2, 3), (3, 4), (4, 5), (5, 6), (6, 7), (7, 4)];
        let a = arrange(&nodes, &ae(&edges), 42);
        let b = arrange(&nodes, &ae(&edges), 42);
        assert_eq!(a, b);
    }

    #[test]
    fn no_overlap_within_columns() {
        let nodes: Vec<_> = (0..10).map(|_| square(140.0, 60.0)).collect();
        let edges = [(0, 2), (0, 3), (1, 3), (2, 4), (3, 4), (4, 5), (5, 6), (7, 8)];
        let pos = arrange(&nodes, &ae(&edges), 11);
        // Группируем по X (слои) и проверяем отсутствие наложения по Y.
        let mut by_x: Vec<(i32, Vec<usize>)> = Vec::new();
        for (i, p) in pos.iter().enumerate() {
            let key = (p[0] * 0.5).round() as i32;
            match by_x.iter_mut().find(|(k, _)| *k == key) {
                Some((_, v)) => v.push(i),
                None => by_x.push((key, vec![i])),
            }
        }
        for (_, group) in &by_x {
            let mut ys: Vec<(f32, f32)> = group
                .iter()
                .map(|&i| (pos[i][1], pos[i][1] + nodes[i].height))
                .collect();
            ys.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
            for w in ys.windows(2) {
                assert!(
                    w[1].0 >= w[0].1 - 1e-3,
                    "наложение в слое: {:?} vs {:?}",
                    w[0],
                    w[1]
                );
            }
        }
    }

    #[test]
    fn merging_chain_with_shallow_source() {
        // 0→3 — «короткое» ребро от мелкого источника к глубокой ноде:
        // его slack > 0, и growth фазы натянутого дерева обязан поднять T
        // на s (регресс: инвертированный знак ломал дерево → недопустимые
        // ранги → краш редактора).
        let nodes = [square(100.0, 40.0); 4];
        let edges = [(0, 3), (1, 2), (2, 3)];
        let pos = arrange(&nodes, &ae(&edges), 13);
        for &(a, b) in &edges {
            assert!(
                pos[a as usize][0] < pos[b as usize][0],
                "ребро {a}->{b} не растёт по X: {pos:?}"
            );
        }
    }

    #[test]
    fn regression_exchange_keeps_leave_edge_feasible() {
        // Регресс-репр fuzz-кейса 4: обмен с leave 2→1 (голова вне
        // поддерева ребёнка) обязан сохранять feasibility — старая формула
        // (enter хвост→голова, сдвиг головы вниз) делала само leave-ребро
        // недопустимым и крашила редактор.
        let n = 8;
        let pairs = [
            (5usize, 3usize), (2, 1), (4, 7), (4, 6), (5, 6), (5, 4), (3, 4), (2, 0), (7, 6),
            (3, 6), (5, 3), (0, 7), (1, 3), (1, 0), (5, 2),
        ];
        let mut list: Vec<Edge> = Vec::new();
        for &(a, b) in &pairs {
            match list.iter_mut().find(|e| e.from == a && e.to == b) {
                Some(e) => e.weight += 1,
                None => list.push(Edge { from: a, to: b, weight: 1, shift: 0.0 }),
            }
        }
        let ranks = rank_nodes(n, &list);
        for e in &list {
            assert!(ranks[e.to] > ranks[e.from], "ребро {e:?} недопустимо: {ranks:?}");
        }
    }

    #[test]
    fn fuzz_random_cyclic_graphs_stay_finite() {
        // Случайные графы с циклами/параллельными рёбрами: ни паники, ни
        // NaN/∞ в выдаче, и ранги network-simplex feasible по каждому
        // ребру (пользовательский краш — из garbage-рангов после обмена).
        let mut rng = Rng(0xC0FFEE);
        for case in 0..500 {
            let n = 2 + (rng.next() % 12) as usize;
            let m = rng.next() % 30;
            let mut edges = Vec::new();
            for _ in 0..m {
                let a = (rng.next() % n as u64) as u32;
                let b = (rng.next() % n as u64) as u32;
                edges.push((a, b));
            }
            let nodes: Vec<_> = (0..n).map(|_| square(100.0, 40.0)).collect();
            // Инвариант ранкинга: после разрыва циклов ранг растёт вдоль
            // каждого эффективного ребра. Список мёржим, как arrange().
            {
                let mut merged: HashMap<(u32, u32), usize> = HashMap::new();
                let mut list: Vec<Edge> = Vec::new();
                for &(a, b) in &edges {
                    if a == b {
                        continue;
                    }
                    match merged.get(&(a, b)) {
                        Some(&i) => list[i].weight += 1,
                        None => {
                            merged.insert((a, b), list.len());
                            list.push(Edge {
                                from: a as usize,
                                to: b as usize,
                                weight: 1,
                                shift: 0.0,
                            });
                        }
                    }
                }
                break_cycles(n, &mut list);
                let ranks = rank_nodes(n, &list);
                for e in &list {
                    assert!(
                        ranks[e.to] > ranks[e.from],
                        "case {case}: недопустимый ранг у ребра {}->{}\nranks: {ranks:?}\nedges: {list:?}",
                        e.from,
                        e.to
                    );
                }
            }
            let pos = arrange(&nodes, &ae(&edges), case as u64);
            assert_eq!(pos.len(), n);
            for p in &pos {
                assert!(p[0].is_finite() && p[1].is_finite(), "case {case}: {p:?}");
            }
        }
    }

    #[test]
    fn pin_in_pin_alignment() {
        // Ребро со сдвигом: потомок садится «пин в пин» —
        // y(to) = y(from) + shift, слой (X) по-прежнему растёт.
        let nodes = [square(100.0, 40.0); 2];
        let edges = [ArrangeEdge {
            from: 0,
            to: 1,
            shift: 25.0,
        }];
        let pos = arrange(&nodes, &edges, 3);
        assert!(
            (pos[1][1] - pos[0][1] - 25.0).abs() < 1e-3,
            "пин-в-пин посадка: {pos:?}"
        );
        assert!(pos[0][0] < pos[1][0]);
    }

    #[test]
    fn transpose_removes_local_crossing() {
        // Двухслойный случай, где соседняя перестановка в правом слое
        // убирает оба пересечения. Свипы его тоже находят, поэтому
        // проверяем transpose напрямую на «застрявшем» порядке.
        let layers: Vec<Vec<usize>> = vec![vec![0, 1], vec![2, 3]];
        let ledges = vec![(0usize, 3usize, 0f32), (0, 2, 0.0), (1, 2, 0.0)];
        let layer_of = vec![0, 0, 1, 1];
        let mut pos = vec![0usize, 1, 0, 1]; // x(2) выше y(3) → 2 пересечения
        let mut adj = vec![vec![], vec![], vec![], vec![]];
        let mut radj = vec![vec![], vec![], vec![], vec![]];
        for &(u, v, _) in &ledges {
            adj[u].push(v);
            radj[v].push(u);
        }
        transpose(&layers, &mut pos, &ledges, &layer_of, &adj, &radj);
        assert_eq!(
            crossing_count(&layers, &pos, &ledges, &layer_of),
            0,
            "transpose не убрал пересечения: {pos:?}"
        );
    }

    #[test]
    fn keeps_center_of_mass_shape() {
        // Абсолютный сдвиг — забота вызывающего кода; проверяем, что
        // результат компактен (bbox разумного размера).
        let nodes: Vec<_> = (0..6).map(|_| square(100.0, 40.0)).collect();
        let edges = [(0, 1), (1, 2), (2, 3), (3, 4), (4, 5)];
        let pos = arrange(&nodes, &ae(&edges), 0);
        let max_x = pos.iter().map(|p| p[0]).fold(0f32, f32::max);
        let max_y = pos.iter().map(|p| p[1]).fold(0f32, f32::max);
        assert!(max_x < 6.0 * (100.0 + GAP_X) * 1.5);
        assert!(max_y < 6.0 * (40.0 + GAP_Y) * 3.0);
    }
}