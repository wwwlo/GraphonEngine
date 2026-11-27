//! Авто-раскладка нод канваса: слоистая раскладка Sugiyama для behavior- и
//! shader-графов (кнопка «Упорядочить» в панелях редакторов).
//!
//! Алгоритмы реализованы по опубликованным статьям — чистая реализация под
//! лицензией проекта (MIT), без перевода кода GPL-аддонов:
//! - ранкинг network-simplex — Gansner, Koutsofios, North, Vo, «A Technique
//!   for Drawing Directed Graphs», IEEE TSE 19(3), 1993 (feasible tree,
//!   cut values, обмены рёбер);
//! - уменьшение пересечений барицентрическими свипами — Eades, Wormald 1994;
//! - добивка порядка просеиванием (sifting) — Matuszewski, Schönfeld,
//!   Molitor, «Using Sifting for k-Layer Straightline Crossing
//!   Minimization», GD 1999 (нода проходит все позиции слоя, перестановка
//!   со следующим соседом меняет пересечения только на парах их рёбер);
//! - устранение наложений нод — Gansner, Hu, «Efficient, Proximity-
//!   Preserving Node Overlap Removal», JGAA 14(1), 2010 (минимально-
//!   смещающие проекции на линеаризованные ограничения наложения);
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
    let simplex_ranks = rank_nodes(n, &list);
    // 2b. Кроссинг-осознанный ранкинг: переназначение слоёв с фидбеком от
    //     числа пересечений (network simplex минимизирует длину рёбер, а не
    //     пересечения — фаза добирает разницу там, где ордеринг в фиксирован-
    //     ных слоях уперся в плато).
    let ranks = rerank_by_crossings(nodes, &list, seed, &simplex_ranks);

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
    // 5b. Жёсткая связка Y с оптимизированным порядком: Y внутри слоя
    // обязан расти в порядке pos. Иначе наложённые ноды (BK склеивает
    // блоки при равных offset'ах) разведёт пост-процесс в произвольном
    // порядке, и видимые пересечения перестанут совпадать с теми, что
    // оптимизировались. Зазор минимальный (1 px): каскад от проталкивания
    // длинных стеков не должен раздувать Σ|Δy|; эстетический GAP_Y и так
    // даёт BK между блоками. Цена — посадка пин-в-пин ломается ровно там,
    // где без этого наложение (пересечения — метрика первичнее).
    let mut y = ys[best_y].0.clone();
    for layer in &layers {
        let mut bottom: Option<f32> = None;
        for &v in layer {
            if let Some(b) = bottom {
                y[v] = y[v].max(b + 1.0);
            }
            bottom = Some(y[v] + lnodes[v].height);
        }
    }

    // 6. X: послойный свип с зазором, растущим у «пересекающих» рёбер.
    let x = assign_x(&lnodes, &layers, &ledges, &y);

    // 7. Позиции реальных нод.
    let mut out = vec![[0.0; 2]; n];
    for (i, node) in lnodes.iter().enumerate() {
        if let Some(real) = node.real {
            out[real] = [x[i], y[i]];
        }
    }

    // 8. Страховка от наложений: склейка блоков Brandes–Köpf может наложить
    //    ноды одного слоя (общий корень блока, близкие offset'ы). Слои при
    //    этом не трогаются: x-диапазоны слоев дизъюнктны с зазором, центры
    //    нод слоя совпадают по X → сдвиги строго вертикальны, инвариант
    //    «ранг растёт вдоль ребра» сохраняется.
    {
        let mut centers: Vec<[f32; 2]> = out
            .iter()
            .enumerate()
            .map(|(i, p)| [p[0] + nodes[i].width / 2.0, p[1] + nodes[i].height / 2.0])
            .collect();
        remove_overlaps(nodes, &mut centers, 0.0);
        for (i, c) in centers.iter().enumerate() {
            out[i] = [c[0] - nodes[i].width / 2.0, c[1] - nodes[i].height / 2.0];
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
        let mut q: std::collections::VecDeque<usize> = (0..n).filter(|&v| indeg[v] == 0).collect();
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
// Кроссинг-осознанный ранкинг: локальный поиск по feasible-рангам с фидбеком
// от числа пересечений. Network simplex минимизирует суммарную длину рёбер
// и не видит пересечений; исследование на графах проекта (стенд arrange::
// research) показало: переназначение слоёв участников пересечений снимает на
// fps_controller.geb 7→5 пересечений, на прочих 12 графах проекта — no-op.
// Метод — iterated local search (Lourenço, Martin, Stützle 2003, де-факто
// стандарт выхода за плато локальных спусков):
//   1. спуск «первое улучшение» по всем нодам (кандидаты — подъём/опускание
//      до топологической границы и подтягивания к концам инцидентных рёбер);
//   2. серия пинков: 2 случайные «горячие» ноды (участники текущих
//      пересечений) сдвигаются на случайный допустимый ранг, затем спуск
//      только по горячим нодам; принимается лучший локальный оптимум;
//   3. добивка полным спуском по всем нодам.
// Оракул — усечённый бюджет упорядочивания (4 рестарта × 8 свипов; при
// (2,4) те же 5 пересечений, но dy хуже на ~8% — грубый оракул выбирает
// более косую траекторию равной кроссинговости), общий бюджет
// MAX_PROBE_EVALS; финал подтверждается ПОЛНЫМ бюджетом — без подтверждения
// остаются ранги симплекса (страховка от шума дешёвого оракула). Всё
// детерминировано при фиксированном seed (пинки — через Rng(seed)).
// Исследованный потолок: на fps_controller.geb ни размер пинков (64),
// ни точность оракула ниже 5 не опускают — 5 это плато соседства
// «одна нода ± пинки», дальше только коррелированные ходы/ILP.
// shortcut: MAX_PROBE_EVALS и PERTURBATIONS фиксированы — на графах крупнее
// сотни нод резать по времени (сначала пинки, потом бюджет спуска).
// ---------------------------------------------------------------------------

/// Число пересечений слоистого графа по данным рангам; бюджет упорядочивания
/// явный — поиск ходит усечённым, продакшен-фазы полным.
fn crossings_with_budget(
    nodes: &[ArrangeNode],
    edges: &[Edge],
    ranks: &[i32],
    seed: u64,
    restarts: usize,
    sweep: usize,
) -> u64 {
    let (_lnodes, ledges, layers) = build_layers(nodes, edges, ranks);
    order_layers_budget(&layers, &ledges, seed, restarts, sweep).1
}

/// Нижняя топологическая граница ранга v (max предков + 1).
fn rank_floor(edges: &[Edge], ranks: &[i32], v: usize) -> i32 {
    let mut floor = 0;
    for e in edges {
        if e.to == v {
            floor = floor.max(ranks[e.from] + 1);
        }
    }
    floor
}

/// Верхняя топологическая граница ранга v (min потомков − 1). Лист без
/// потомков неподвижен: i32::MAX улетел бы в build_layers как max_rank и
/// раздул бы вектор слоёв до 2 млрд элементов (выловлено по 49-гигабайтному
/// взлёту RSS исследовательского стенда).
fn rank_ceil(edges: &[Edge], ranks: &[i32], v: usize) -> i32 {
    let mut ceil = i32::MAX;
    for e in edges {
        if e.from == v {
            ceil = ceil.min(ranks[e.to] - 1);
        }
    }
    if ceil == i32::MAX {
        ranks[v]
    } else {
        ceil
    }
}

/// Кандидаты нового ранга ноды: до топологической границы и к концам
/// инцидентных рёбер (целевые len=1); недопустимые (вне floor..ceil) отсеяны.
fn rank_candidates(edges: &[Edge], ranks: &[i32], v: usize) -> Vec<i32> {
    let mut out = Vec::new();
    let floor = rank_floor(edges, ranks, v);
    let ceil = rank_ceil(edges, ranks, v);
    if ranks[v] > floor {
        out.push(floor);
        out.push(ranks[v] - 1);
    }
    if ranks[v] < ceil {
        out.push(ceil);
        out.push(ranks[v] + 1);
    }
    for e in edges {
        if e.to == v {
            let r = ranks[e.from] + 1;
            if r < ranks[v] && r >= floor && !out.contains(&r) {
                out.push(r);
            }
        } else if e.from == v {
            let r = ranks[e.to] - 1;
            if r > ranks[v] && r <= ceil && !out.contains(&r) {
                out.push(r);
            }
        }
    }
    out
}

/// Ноды, инцидентные хотя бы одной пересекающейся паре рёбер (по оракулу
/// усечённого бюджета). Пусто ⇔ раскладка без пересечений.
fn hot_nodes(nodes: &[ArrangeNode], edges: &[Edge], ranks: &[i32], seed: u64) -> Vec<usize> {
    let (lnodes, ledges, layers) = build_layers(nodes, edges, ranks);
    let total: usize = layers.iter().map(Vec::len).sum();
    let mut layer_of = vec![0usize; total];
    for (i, layer) in layers.iter().enumerate() {
        for &v in layer {
            layer_of[v] = i;
        }
    }
    let (pos, crossings) = order_layers_budget(&layers, &ledges, seed, 4, 8);
    if crossings == 0 {
        return Vec::new();
    }
    let mut hot = vec![false; nodes.len()];
    let mut by_layer: Vec<Vec<(usize, usize, usize, usize)>> = (0..layers.len().saturating_sub(1))
        .map(|_| Vec::new())
        .collect();
    for &(u, v, _) in &ledges {
        let li = layer_of[u];
        if li + 1 < layers.len() && layer_of[v] == li + 1 {
            by_layer[li].push((pos[u], pos[v], u, v));
        }
    }
    for pairs in &by_layer {
        for a in 0..pairs.len() {
            for b in (a + 1)..pairs.len() {
                let (pa1, pv1, u1, v1) = pairs[a];
                let (pa2, pv2, u2, v2) = pairs[b];
                if (pa1 < pa2 && pv1 > pv2) || (pa1 > pa2 && pv1 < pv2) {
                    for x in [u1, v1, u2, v2] {
                        if let Some(r) = lnodes[x].real {
                            hot[r] = true;
                        }
                    }
                }
            }
        }
    }
    (0..nodes.len()).filter(|&i| hot[i]).collect()
}

/// Спуск «первое улучшение» по списку нод; жуёт общий бюджет оценок.
fn descend(
    nodes: &[ArrangeNode],
    edges: &[Edge],
    seed: u64,
    mut ranks: Vec<i32>,
    mut cur: u64,
    allowed: &[usize],
    budget: &mut usize,
) -> (Vec<i32>, u64) {
    let mut trial = ranks.clone();
    loop {
        if *budget == 0 || cur == 0 {
            break;
        }
        let mut taken: Option<(usize, i32, u64)> = None;
        'scan: for &v in allowed {
            for cand in rank_candidates(edges, &ranks, v) {
                trial.copy_from_slice(&ranks);
                trial[v] = cand;
                let c = crossings_with_budget(nodes, edges, &trial, seed, 4, 8);
                *budget -= 1;
                if c < cur {
                    taken = Some((v, cand, c));
                    break 'scan;
                }
                if *budget == 0 {
                    break 'scan;
                }
            }
        }
        match taken {
            Some((v, cand, c)) => {
                ranks[v] = cand;
                cur = c;
            }
            None => break,
        }
    }
    (ranks, cur)
}

/// Переназначить слои с фидбеком от числа пересечений (ILS). Возвращает
/// ранги симплекса, если поиск не дал подтверждённого полным бюджетом
/// улучшения.
fn rerank_by_crossings(
    nodes: &[ArrangeNode],
    edges: &[Edge],
    seed: u64,
    simplex: &[i32],
) -> Vec<i32> {
    let n = nodes.len();
    if n < 2 || edges.is_empty() {
        return simplex.to_vec();
    }
    const MAX_PROBE_EVALS: usize = 1500;
    const PERTURBATIONS: usize = 8;
    let mut budget = MAX_PROBE_EVALS;
    let all: Vec<usize> = (0..n).collect();
    let start = crossings_with_budget(nodes, edges, simplex, seed, 4, 8);
    budget -= 1;
    if start == 0 {
        return simplex.to_vec();
    }
    // Полный счёт симплекса нужен в конце независимо от траектории поиска.
    // Вычисляем один раз; нулевой результат заранее исключает любое улучшение.
    let simplex_full = crossings_with_budget(nodes, edges, simplex, seed, 16, SWEEP_ITERATIONS);
    if simplex_full == 0 {
        return simplex.to_vec();
    }
    let (mut best, mut best_c) = descend(
        nodes,
        edges,
        seed,
        simplex.to_vec(),
        start,
        &all,
        &mut budget,
    );
    // Пинки по горячим нодам вокруг лучшего найденного оптимума.
    let mut rng = Rng(seed ^ 0x1CE5_EED);
    for _ in 0..PERTURBATIONS {
        if budget == 0 || best_c == 0 {
            break;
        }
        let hot = hot_nodes(nodes, edges, &best, seed);
        if hot.len() < 2 {
            break;
        }
        let mut kick = best.clone();
        for _ in 0..2 {
            let v = hot[(rng.next() % hot.len() as u64) as usize];
            let cands = rank_candidates(edges, &kick, v);
            if cands.is_empty() {
                continue;
            }
            let cand = cands[(rng.next() % cands.len() as u64) as usize];
            kick[v] = cand;
        }
        let kc = crossings_with_budget(nodes, edges, &kick, seed, 4, 8);
        budget = budget.saturating_sub(1);
        let (nr, nc) = descend(nodes, edges, seed, kick, kc, &hot, &mut budget);
        if nc < best_c {
            best = nr;
            best_c = nc;
        }
    }
    // Добивка полным соседством: пинки могли открыть улучшения в «холодных»
    // нодах, спуск по горячим их не увидел. Ноль уже является оптимумом.
    if best_c > 0 {
        let (final_ranks, final_c) =
            descend(nodes, edges, seed, best.clone(), best_c, &all, &mut budget);
        best = final_ranks;
        best_c = final_c;
    }
    if best_c == 0 {
        return best;
    }
    // Подтверждение полным бюджетом: шум дешёвого оракула мог увести в
    // точку, где полное упорядочивание не лучше симплекса.
    if crossings_with_budget(nodes, edges, &best, seed, 16, SWEEP_ITERATIONS) < simplex_full {
        best
    } else {
        simplex.to_vec()
    }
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

fn order_layers(layers: &[Vec<usize>], ledges: &[(usize, usize, f32)], seed: u64) -> Vec<usize> {
    order_layers_budget(layers, ledges, seed, 16, SWEEP_ITERATIONS).0
}

/// order_layers с явным бюджетом: `restarts` запусков свипов по
/// `sweep_iters` итераций. Полный arrange() крутит (16, 24); усечённый
/// бюджет используется исследовательским стендом кроссинг-ранкинга как
/// дешёвый оракул для перебора рангов (финальная оценка кандидата всё
/// равно полным бюджетом).
fn order_layers_budget(
    layers: &[Vec<usize>],
    ledges: &[(usize, usize, f32)],
    seed: u64,
    restarts: usize,
    sweep_iters: usize,
) -> (Vec<usize>, u64) {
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

    let identity = {
        let mut pos = vec![0usize; total];
        for layer in layers {
            for (i, &v) in layer.iter().enumerate() {
                pos[v] = i;
            }
        }
        pos
    };

    // Параллельно: джиттер равных барицентров разводит свипы по разным
    // локальным оптимумам — Gutwenger–Mutzel (GD 2004) фиксируют большой
    // разброс случайных эвристик (на fps_controller, 116 нод: 6…54
    // пересечений по сидам при том же бюджете). restarts запусков с
    // разными сидами, берём лучший порядок. Цена — ×restarts только фазы
    // упорядочивания (ранкинг и слои общие), на канвасе редактора это
    // единицы миллисекунд; срез при росте графов — крутить restarts
    // параллельно или урезать по бюджету времени.
    let mut best_pos = identity.clone();
    let mut best = crossing_count(layers, &identity, ledges, &layer_of);
    'restarts: for restart in 0..restarts {
        let mut pos = identity.clone();
        let mut rng = Rng(seed.wrapping_add(restart as u64));
        for it in 0..sweep_iters {
            let forward = it % 2 == 0;
            sweep(forward, layers, &mut pos, &adj, &radj, &mut rng);
            // Докручиваем локальным transpose — свипы сходятся к оптимуму,
            // который соседняя перестановка ещё улучшает.
            transpose(layers, &mut pos, ledges, &layer_of, &adj, &radj);
            // Добивка sifting'ом: ноды «перепрыгивают» через несколько
            // позиций туда, куда transpose шаг за шагом подняться не может.
            sifting_pass(forward, layers, &mut pos, &layer_of, &adj, &radj);
            transpose(layers, &mut pos, ledges, &layer_of, &adj, &radj);
            let c = crossing_count(layers, &pos, ledges, &layer_of);
            if c < best {
                best = c;
                best_pos = pos.clone();
            }
            if c == 0 {
                break 'restarts;
            }
        }
    }
    // При нуле пересечений полировка не может заменить лучший порядок:
    // обновление ниже строгое, поэтому возвращаем его без лишних проходов.
    if best == 0 {
        return (best_pos, best);
    }
    // Финальная полировка лучшего порядка: transpose → sifting в обе
    // стороны → transpose.
    let mut pos = best_pos.clone();
    transpose(layers, &mut pos, ledges, &layer_of, &adj, &radj);
    sifting_pass(true, layers, &mut pos, &layer_of, &adj, &radj);
    transpose(layers, &mut pos, ledges, &layer_of, &adj, &radj);
    sifting_pass(false, layers, &mut pos, &layer_of, &adj, &radj);
    transpose(layers, &mut pos, ledges, &layer_of, &adj, &radj);
    transpose(layers, &mut pos, ledges, &layer_of, &adj, &radj);
    let polished = crossing_count(layers, &pos, ledges, &layer_of);
    if polished < best {
        best = polished;
        best_pos = pos;
    }
    (best_pos, best)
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
                let (cur, swapped) = pair_layer_crossings(a, b, layers, layer_of, adj, radj, pos);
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
/// слоями в текущем и обратном порядке (`first` слева от `second`).
fn pair_layer_crossings(
    first: usize,
    second: usize,
    layers: &[Vec<usize>],
    layer_of: &[usize],
    adj: &[Vec<usize>],
    radj: &[Vec<usize>],
    pos: &[usize],
) -> (u64, u64) {
    let mut current = 0u64;
    let mut equal = 0u64;
    let mut pairs = 0u64;
    let li = layer_of[first];
    for nl in [li.wrapping_sub(1), li + 1] {
        if nl == li || nl >= layers.len() {
            continue;
        }
        for &a in adj[first].iter().chain(radj[first].iter()) {
            if layer_of[a] != nl {
                continue;
            }
            for &b in adj[second].iter().chain(radj[second].iter()) {
                if layer_of[b] != nl {
                    continue;
                }
                pairs += 1;
                if pos[a] > pos[b] {
                    current += 1;
                } else if pos[a] == pos[b] {
                    equal += 1;
                }
            }
        }
    }
    // Для неравных позиций пересечение либо есть в текущем порядке, либо
    // появляется после обмена; общая целевая позиция не пересекается никогда.
    (current, pairs - current - equal)
}

// ---------------------------------------------------------------------------
// Sifting (Matuszewski, Schönfeld, Molitor 1999): односторонние проходы —
// для каждого слоя при зафиксированном соседнем слое каждая нода v слоя
// «просеивается» через все его позиции. Перестановка v со следующим соседом
// w меняет число пересечений только на парах рёбер (v, w): все прочие пары
// либо неподвижны, либо меняют обе координаты согласованно. delta обмена
// (v опускается под w): |Nv|·|Nw| − 2·c_gt − eq, где Nv, Nw — позиции
// соседей в зафиксированном слое, c_gt — пары (a ∈ Nv, b ∈ Nw) с a > b
// до обмена, eq — пары с общей позицией (такие рёбра не пересекаются ни
// в одном порядке). Стоимость прохода — O(Σ_k |L_k|² · d²): позиции
// соседей кэшируются один раз на обрабатываемый слой, дельта обмена
// вычисляется за O(d²) на шаг.
//
// Просеивание двустороннее (GE): вклад ноды считается сразу против ОБОИХ
// соседних слоёв — дельта обмена v и w складывается из левой и правой
// сторон. Краевые слои вырождаются в односторонний случай.
// ---------------------------------------------------------------------------

/// Соседи ноды в соседних слоях: (позиции слева в li−1, позиции справа
/// в li+1). Отсутствующая сторона — пустой список.
#[allow(clippy::too_many_arguments)]
fn side_neighbors(
    u: usize,
    li: usize,
    layer_count: usize,
    layer_of: &[usize],
    adj: &[Vec<usize>],
    radj: &[Vec<usize>],
    pos: &[usize],
) -> (Vec<usize>, Vec<usize>) {
    let left = if li > 0 {
        let fixed = li - 1;
        radj[u]
            .iter()
            .copied()
            .filter(|&x| layer_of[x] == fixed)
            .map(|x| pos[x])
            .collect()
    } else {
        Vec::new()
    };
    let right = if li + 1 < layer_count {
        let fixed = li + 1;
        adj[u]
            .iter()
            .copied()
            .filter(|&x| layer_of[x] == fixed)
            .map(|x| pos[x])
            .collect()
    } else {
        Vec::new()
    };
    (left, right)
}

/// Дельта числа пересечений пары (v, w) на одной стороне при обмене
/// (v опускается под w): |Nv|·|Nw| − 2·c_gt − eq.
fn side_delta(a: &[usize], b: &[usize]) -> i64 {
    let mut c_gt = 0i64;
    let mut eq = 0i64;
    for &pa in a {
        for &pb in b {
            if pa > pb {
                c_gt += 1;
            } else if pa == pb {
                eq += 1;
            }
        }
    }
    a.len() as i64 * b.len() as i64 - 2 * c_gt - eq
}

/// Просеять ноду v через все позиции слоя; `order` — живой порядок слоя
/// (без фиктивных выборок, просто текущая перестановка), `pos` — позиции
/// всех нод в их слоях. При равенстве минимумов нода остаётся на месте.
fn sift_node(
    v: usize,
    order: &mut Vec<usize>,
    pos: &mut [usize],
    neighbors: &[(Vec<usize>, Vec<usize>)],
) {
    let (lv, rv) = &neighbors[v];
    if lv.is_empty() && rv.is_empty() {
        // Рёбер к соседним слоям нет: вклад v постоянен, двигать бессмысленно.
        return;
    }
    let orig = pos[v];
    order.remove(orig);
    // cross(v @ slot 0) = 0: пары считаются по нижней ноде, выше v никого.
    let mut best_cross = 0i64;
    let mut best_slot = 0usize;
    let mut cur = 0i64;
    let mut orig_cross = 0i64;
    for (j, &w) in order.iter().enumerate() {
        let (lw, rw) = &neighbors[w];
        cur += side_delta(lv, lw) + side_delta(rv, rw);
        if j + 1 == orig {
            orig_cross = cur;
        }
        if cur < best_cross {
            best_cross = cur;
            best_slot = j + 1;
        }
    }
    // Равный минимум в исходной позиции — не двигаем (стабильность).
    if orig_cross <= best_cross {
        best_slot = orig;
    }
    order.insert(best_slot, v);
    for (slot, &u) in order.iter().enumerate() {
        pos[u] = slot;
    }
}

fn sifting_pass(
    forward: bool,
    layers: &[Vec<usize>],
    pos: &mut [usize],
    layer_of: &[usize],
    adj: &[Vec<usize>],
    radj: &[Vec<usize>],
) {
    let range: Vec<usize> = if forward {
        (0..layers.len()).collect()
    } else {
        (0..layers.len()).rev().collect()
    };
    let mut neighbors: Vec<(Vec<usize>, Vec<usize>)> =
        (0..pos.len()).map(|_| (Vec::new(), Vec::new())).collect();
    for li in range {
        // Соседние слои неподвижны, пока просеивается текущий: позиции
        // соседей каждой ноды вычисляются один раз на слой, а не на каждый
        // пробный сдвиг.
        for &v in &layers[li] {
            neighbors[v] = side_neighbors(v, li, layers.len(), layer_of, adj, radj, pos);
        }
        let mut order: Vec<usize> = layers[li].to_vec();
        order.sort_by_key(|&v| pos[v]);
        // Снимок множества: каждая нода слоя просеивается ровно раз,
        // порядок обхода — позиции на момент начала прохода по слою.
        for v in order.clone() {
            sift_node(v, &mut order, pos, &neighbors);
        }
    }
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
        // Джиттер ломает равные барицентры детерминированно (seed). Он
        // предвычисляется по слоту: RNG внутри comparator нарушает total order.
        let jitter: Vec<f64> = (0..keys.len()).map(|_| rng.f64_unit() * 1e-3).collect();
        keys.sort_by(|a, b| {
            let ka = a.1 + jitter[a.0];
            let kb = b.1 + jitter[b.0];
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
    let mut by_layer: Vec<Vec<(usize, usize)>> = (0..layers.len().saturating_sub(1))
        .map(|_| Vec::new())
        .collect();
    for &(u, v, _) in ledges {
        let li = layer_of[u];
        if li + 1 < layers.len() && layer_of[v] == li + 1 {
            by_layer[li].push((pos[u], pos[v]));
        }
    }
    let mut total = 0u64;
    for (i, pairs) in by_layer.iter_mut().enumerate() {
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
// Устранение наложений нод — Gansner, Hu, «Efficient, Proximity-Preserving
// Node Overlap Removal», JGAA 14(1), 2010. Центры нод связаны осязаемыми
// ограничениями (p_v − p_u)·n ≥ sep_uv: n — единичный вектор между центрами,
// sep_uv = h_u(n) + h_v(n) — сумма проекционных радиусов прямоугольников
// (h = (w·|nx| + h·|ny|)/2, опорная функция суммы Минковского). Выполненное
// ограничение гарантирует отсутствие наложения пары: точка за пределами
// опоры выпуклой оболочки Минковского не лежит в ней. Ограничения
// удовлетворяются проекциями с минимумом суммарной работы: каждая сторона
// сдвигается на половину недовода вдоль n — это решение min Σ|p − q|².
// Внешний цикл перестраивает ограничения (релаксация двигает ноды, новые
// пары могут наложиться), пока наложения не исчезнут.
// shortcut: поиск наложенных пар — все-ко-всем O(n²) вместо триангуляции
// Делоне из статьи (там — O(n) рёбер близости): при n ≲ 500 нод канваса
// это ≤ 125k проверок (микросекунды); апгрейд — Bowyer–Watson DT при
// росте графов за тысячу нод.
// ---------------------------------------------------------------------------

/// Ограничение наложения пары: (p_v − p_u)·n ≥ sep.
struct OlapConstraint {
    u: usize,
    v: usize,
    nx: f64,
    ny: f64,
    sep: f64,
}

/// Половинные размеры нод с учётом зазора `pad` (не наложение ⇔ центры
/// разнесены по X или Y не меньше суммы половинных размеров).
fn half_sizes(nodes: &[ArrangeNode], pad: f32) -> Vec<[f64; 2]> {
    nodes
        .iter()
        .map(|nd| {
            [
                (nd.width.max(1.0) + pad) as f64 / 2.0,
                (nd.height.max(1.0) + pad) as f64 / 2.0,
            ]
        })
        .collect()
}

/// Все наложенные пары → линеаризованные ограничения по текущим центрам.
fn olap_constraints(p: &[[f64; 2]], half: &[[f64; 2]]) -> Vec<OlapConstraint> {
    let mut cons = Vec::new();
    for u in 0..p.len() {
        for v in (u + 1)..p.len() {
            let (hu, hv) = (half[u], half[v]);
            let dx = (p[v][0] - p[u][0]).abs();
            let dy = (p[v][1] - p[u][1]).abs();
            if dx >= hu[0] + hv[0] || dy >= hu[1] + hv[1] {
                continue; // не наложены — по этой оси или обеих
            }
            let mut nx = p[v][0] - p[u][0];
            let mut ny = p[v][1] - p[u][1];
            let len = nx.hypot(ny);
            if len < 1e-9 {
                // Совпавшие центры: детерминированное ВЕРТИКАЛЬНОЕ
                // направление — в раскладке arrange наложения живут внутри
                // слоя (центры по X совпадают), горизонтальный сдвиг
                // вытащил бы ноду в соседний слой.
                nx = 0.0;
                ny = 1.0;
            } else {
                nx /= len;
                ny /= len;
            }
            // Опорная функция суммы Минковского по направлению n.
            let sep = hu[0] * nx.abs() + hu[1] * ny.abs() + hv[0] * nx.abs() + hv[1] * ny.abs();
            cons.push(OlapConstraint { u, v, nx, ny, sep });
        }
    }
    cons
}

/// Проекционная релаксация: гашение недоводов (p_v − p_u)·n ≥ sep попарно
/// сдвигом обеих сторон на deficit/2 вдоль n (равные веса: симметрично и
/// детерминированно; взвешивание по площади — апгрейд из статьи).
fn olap_relax(p: &mut [[f64; 2]], cons: &[OlapConstraint]) {
    const RELAX_ITERS: usize = 64;
    for _ in 0..RELAX_ITERS {
        let mut moved = false;
        for c in cons {
            let d = (p[c.v][0] - p[c.u][0]) * c.nx + (p[c.v][1] - p[c.u][1]) * c.ny;
            let deficit = c.sep - d;
            if deficit > 1e-9 {
                let half_move = deficit / 2.0;
                p[c.u][0] -= half_move * c.nx;
                p[c.u][1] -= half_move * c.ny;
                p[c.v][0] += half_move * c.nx;
                p[c.v][1] += half_move * c.ny;
                moved = true;
            }
        }
        if !moved {
            break;
        }
    }
}

/// Убрать наложения прямоугольных нод, сместив центры минимально.
/// `pad` — дополнительный зазор в единицах канваса (0 — вплотную).
/// Работает как no-op, если наложений нет. Детерминировано.
pub fn remove_overlaps(nodes: &[ArrangeNode], centers: &mut [[f32; 2]], pad: f32) {
    let n = nodes.len();
    if n < 2 || centers.len() != n {
        return;
    }
    let half = half_sizes(nodes, pad);
    let mut p: Vec<[f64; 2]> = centers.iter().map(|c| [c[0] as f64, c[1] as f64]).collect();
    // Конфликтующие ограничения (нода зажата между двумя) сходятся
    // попеременными проекциями геометрически: дефицит ~×0.5 за две
    // внешние итерации, поэтому бюджет итераций большой + отслеживание
    // лучшего состояния — выдача никогда не хуже входной раскладки.
    const OUTER_ITERS: usize = 64;
    let mut best_p = p.clone();
    let mut best_deficit = f64::INFINITY;
    for _ in 0..OUTER_ITERS {
        let cons = olap_constraints(&p, &half);
        let deficit: f64 = cons
            .iter()
            .map(|c| {
                let d = (p[c.v][0] - p[c.u][0]) * c.nx + (p[c.v][1] - p[c.u][1]) * c.ny;
                (c.sep - d).max(0.0)
            })
            .sum();
        if deficit < best_deficit {
            best_deficit = deficit;
            best_p = p.clone();
        }
        if cons.is_empty() {
            break;
        }
        olap_relax(&mut p, &cons);
    }
    // Финальное состояние после последней релаксации — тоже кандидат.
    let cons = olap_constraints(&p, &half);
    let deficit: f64 = cons
        .iter()
        .map(|c| {
            let d = (p[c.v][0] - p[c.u][0]) * c.nx + (p[c.v][1] - p[c.u][1]) * c.ny;
            (c.sep - d).max(0.0)
        })
        .sum();
    if deficit < best_deficit {
        best_p = p;
    }
    for (c, dst) in centers.iter_mut().enumerate() {
        dst[0] = best_p[c][0] as f32;
        dst[1] = best_p[c][1] as f32;
    }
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
        ArrangeNode {
            width: w,
            height: h,
        }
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
            assert!(xa < xb, "ребро {a}->{b}: слой не растёт ({xa} !< {xb})");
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
        let edges = [
            (0, 1),
            (0, 2),
            (1, 3),
            (2, 3),
            (3, 4),
            (4, 5),
            (5, 6),
            (6, 7),
            (7, 4),
        ];
        let a = arrange(&nodes, &ae(&edges), 42);
        let b = arrange(&nodes, &ae(&edges), 42);
        assert_eq!(a, b);
    }

    #[test]
    fn no_overlap_within_columns() {
        let nodes: Vec<_> = (0..10).map(|_| square(140.0, 60.0)).collect();
        let edges = [
            (0, 2),
            (0, 3),
            (1, 3),
            (2, 4),
            (3, 4),
            (4, 5),
            (5, 6),
            (7, 8),
        ];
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
            (5usize, 3usize),
            (2, 1),
            (4, 7),
            (4, 6),
            (5, 6),
            (5, 4),
            (3, 4),
            (2, 0),
            (7, 6),
            (3, 6),
            (5, 3),
            (0, 7),
            (1, 3),
            (1, 0),
            (5, 2),
        ];
        let mut list: Vec<Edge> = Vec::new();
        for &(a, b) in &pairs {
            match list.iter_mut().find(|e| e.from == a && e.to == b) {
                Some(e) => e.weight += 1,
                None => list.push(Edge {
                    from: a,
                    to: b,
                    weight: 1,
                    shift: 0.0,
                }),
            }
        }
        let ranks = rank_nodes(n, &list);
        for e in &list {
            assert!(
                ranks[e.to] > ranks[e.from],
                "ребро {e:?} недопустимо: {ranks:?}"
            );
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
    fn sifting_pass_untangles_multi_position_jump() {
        // Фиксированный слой [0,1], подвижный [2,3,4]; стартовый порядок
        // (2,3,4) даёт 2 пересечения. Выигрыш даёт перестановка, где нода
        // «перепрыгивает» через несколько позиций — sifting её находит.
        let layers: Vec<Vec<usize>> = vec![vec![0, 1], vec![2, 3, 4]];
        let ledges = vec![(0usize, 3usize, 0f32), (0, 4, 0.0), (1, 2, 0.0)];
        let layer_of = vec![0, 0, 1, 1, 1];
        let mut pos = vec![0usize, 1, 0, 1, 2];
        let mut adj = vec![vec![], vec![], vec![], vec![], vec![]];
        let mut radj = vec![vec![], vec![], vec![], vec![], vec![]];
        for &(u, v, _) in &ledges {
            adj[u].push(v);
            radj[v].push(u);
        }
        assert_eq!(crossing_count(&layers, &pos, &ledges, &layer_of), 2);
        sifting_pass(true, &layers, &mut pos, &layer_of, &adj, &radj);
        assert_eq!(
            crossing_count(&layers, &pos, &ledges, &layer_of),
            0,
            "sifting не убрал пересечения: {pos:?}"
        );
    }

    #[test]
    fn sifting_keeps_optimal_layout() {
        // Обратный порядок (4,3,2) уже оптимален (0 пересечений): sifting
        // обязан не ухудшить раскладку (равные минимумы → нода на месте).
        let layers: Vec<Vec<usize>> = vec![vec![0, 1], vec![2, 3, 4]];
        let ledges = vec![(0usize, 3usize, 0f32), (0, 4, 0.0), (1, 2, 0.0)];
        let layer_of = vec![0, 0, 1, 1, 1];
        let mut pos = vec![0usize, 1, 2, 1, 0];
        let mut adj = vec![vec![], vec![], vec![], vec![], vec![]];
        let mut radj = vec![vec![], vec![], vec![], vec![], vec![]];
        for &(u, v, _) in &ledges {
            adj[u].push(v);
            radj[v].push(u);
        }
        assert_eq!(crossing_count(&layers, &pos, &ledges, &layer_of), 0);
        sifting_pass(true, &layers, &mut pos, &layer_of, &adj, &radj);
        assert_eq!(
            crossing_count(&layers, &pos, &ledges, &layer_of),
            0,
            "sifting ухудшил оптимальный порядок: {pos:?}"
        );
    }

    #[test]
    fn overlap_removal_minimum_work_pair() {
        // Две одинаковые ноды, перекрытие по вертикали на 30 (центры на
        // расстоянии 10, нужно 40): каждая сдвигается ровно на 15 —
        // минимум суммарной работы, направление строго вертикальное.
        let nodes = [square(100.0, 40.0), square(100.0, 40.0)];
        let mut centers = [[50.0, 20.0], [50.0, 30.0]];
        remove_overlaps(&nodes, &mut centers, 0.0);
        assert_eq!(centers[0], [50.0, 5.0]);
        assert_eq!(centers[1], [50.0, 45.0]);
    }

    #[test]
    fn overlap_removal_coincident_centers_split_vertically() {
        // Совпавшие центры: детерминированный вертикальный разъезд ровно
        // на сумму половинных высот (горизонтальный сдвиг вытащил бы
        // ноду из слоя — arrange кладёт наложения внутрь слоёв).
        let nodes = [square(100.0, 40.0), square(100.0, 40.0)];
        let mut centers = [[50.0, 50.0], [50.0, 50.0]];
        remove_overlaps(&nodes, &mut centers, 0.0);
        assert_eq!(centers[0], [50.0, 30.0]);
        assert_eq!(centers[1], [50.0, 70.0]);
    }

    #[test]
    fn overlap_removal_noop_when_clean() {
        // Наложений нет — позиции бит-в-бит сохраняются (Gansner–Hu —
        // «minimum work»: работа ноль).
        let nodes = [square(100.0, 40.0), square(100.0, 40.0), square(60.0, 60.0)];
        let mut centers = [[0.0, 0.0], [200.0, 0.0], [0.0, 200.0]];
        let before = centers;
        remove_overlaps(&nodes, &mut centers, 0.0);
        assert_eq!(centers, before);
    }

    #[test]
    fn arrange_output_has_no_overlaps_fuzz() {
        // Случайные графы с разными размерами нод и пин-сдвигами:
        // пост-процессинг Gansner–Hu обязан гарантировать нулевое число
        // наложений прямоугольников в выдаче arrange.
        let mut rng = Rng(0x0B_A11_5EED);
        for case in 0..300 {
            let n = 2 + (rng.next() % 12) as usize;
            let m = rng.next() % 24;
            let nodes: Vec<_> = (0..n)
                .map(|_| {
                    let w = 60.0 + (rng.next() % 160) as f32;
                    let h = 30.0 + (rng.next() % 90) as f32;
                    square(w, h)
                })
                .collect();
            let mut edges = Vec::new();
            for _ in 0..m {
                let a = (rng.next() % n as u64) as u32;
                let b = (rng.next() % n as u64) as u32;
                if a == b {
                    continue;
                }
                let shift = ((rng.next() % 80) as f32) - 40.0;
                edges.push(ArrangeEdge {
                    from: a,
                    to: b,
                    shift,
                });
            }
            let pos = arrange(&nodes, &edges, case as u64);
            // Прямоугольники из выдачи (левый верх + размер). Наложение —
            // только положительная площадь пересечения; касание по кромке
            // (нулевая площадь) допустимо, как в no_overlap_within_columns.
            let rects: Vec<(f32, f32, f32, f32)> = pos
                .iter()
                .enumerate()
                .map(|(i, p)| (p[0], p[1], nodes[i].width, nodes[i].height))
                .collect();
            for i in 0..n {
                for j in (i + 1)..n {
                    let (ax, ay, aw, ah) = rects[i];
                    let (bx, by, bw, bh) = rects[j];
                    let ix = (ax + aw).min(bx + bw) - ax.max(bx);
                    let iy = (ay + ah).min(by + bh) - ay.max(by);
                    assert!(
                        ix <= 0.05 || iy <= 0.05,
                        "case {case}: ноды {i} и {j} наложены (пересечение {ix:.1}×{iy:.1})\nrects: {rects:?}\nedges: {edges:?}"
                    );
                }
            }
        }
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

    #[test]
    fn rank_candidates_respect_topology() {
        // Кандидаты рангов сидят внутри топологических границ; листья
        // без потомков неподвижны (регресс-репр: i32::MAX-ранг листа
        // взрывал build_layers вектором слоёв на 2 млрд элементов).
        let mut list: Vec<Edge> = Vec::new();
        for &(a, b) in &[(0usize, 1usize), (0, 2), (1, 3), (2, 3)] {
            list.push(Edge {
                from: a,
                to: b,
                weight: 1,
                shift: 0.0,
            });
        }
        let ranks = rank_nodes(4, &list);
        for v in 0..4 {
            let floor = rank_floor(&list, &ranks, v);
            let ceil = rank_ceil(&list, &ranks, v);
            assert!(
                floor <= ranks[v] && ranks[v] <= ceil,
                "нода {v}: ранг вне границ"
            );
            for cand in rank_candidates(&list, &ranks, v) {
                assert!(
                    cand >= floor && cand <= ceil,
                    "нода {v}: кандидат {cand} вне [{floor}, {ceil}]"
                );
            }
        }
        // Лист (только входящие): ранг неподвижен.
        let list2: Vec<Edge> = vec![Edge {
            from: 0,
            to: 1,
            weight: 1,
            shift: 0.0,
        }];
        let ranks2 = rank_nodes(2, &list2);
        assert_eq!(rank_ceil(&list2, &ranks2, 1), ranks2[1], "лист подвижен");
    }

    #[test]
    fn rerank_never_worsens_crossings() {
        // Контракт подтверждения полным бюджетом: на случайных графах
        // rerank_by_crossings не ухудшает число пересечений относительно
        // рангов чистого network simplex.
        let mut rng = Rng(0x5EED_5EED);
        for case in 0..40 {
            let n = 5 + (rng.next() % 10) as usize;
            let m = 6 + rng.next() % 20;
            let mut list: Vec<Edge> = Vec::new();
            for _ in 0..m {
                let a = (rng.next() % n as u64) as usize;
                let b = (rng.next() % n as u64) as usize;
                if a == b {
                    continue;
                }
                match list.iter_mut().find(|e| e.from == a && e.to == b) {
                    Some(e) => e.weight += 1,
                    None => list.push(Edge {
                        from: a,
                        to: b,
                        weight: 1,
                        shift: 0.0,
                    }),
                }
            }
            break_cycles(n, &mut list);
            let nodes: Vec<_> = (0..n).map(|_| square(100.0, 40.0)).collect();
            let simplex = rank_nodes(n, &list);
            let tuned = rerank_by_crossings(&nodes, &list, case as u64 + 1, &simplex);
            // Feasibility сохранена.
            for e in &list {
                assert!(
                    tuned[e.to] > tuned[e.from],
                    "case {case}: недопустимый ранг"
                );
            }
            let before = crossings_with_budget(&nodes, &list, &simplex, case as u64 + 1, 4, 8);
            let after = crossings_with_budget(&nodes, &list, &tuned, case as u64 + 1, 4, 8);
            assert!(
                after <= before,
                "case {case}: rerank ухудшил {before}→{after}"
            );
        }
    }

    fn position_hash(positions: &[[f32; 2]]) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for position in positions {
            for value in position {
                hash ^= value.to_bits() as u64;
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        hash
    }

    fn reference_crossing_count(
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

    #[test]
    fn crossing_count_matches_reference_on_random_layered_graphs() {
        let mut rng = Rng(0xB0C4_E7);
        for case in 0..200 {
            let layer_count = 2 + (rng.next() % 5) as usize;
            let mut layers: Vec<Vec<usize>> = Vec::with_capacity(layer_count);
            let mut layer_of = Vec::new();
            for li in 0..layer_count {
                let width = 1 + (rng.next() % 5) as usize;
                let start = layer_of.len();
                layers.push((start..start + width).collect());
                layer_of.extend(std::iter::repeat_n(li, width));
            }
            let mut pos = vec![0; layer_of.len()];
            for layer in &layers {
                let mut order = layer.clone();
                for i in (1..order.len()).rev() {
                    let j = (rng.next() % (i + 1) as u64) as usize;
                    order.swap(i, j);
                }
                for (slot, v) in order.into_iter().enumerate() {
                    pos[v] = slot;
                }
            }
            let mut ledges = Vec::new();
            for _ in 0..40 {
                let li = (rng.next() % (layer_count - 1) as u64) as usize;
                let from = layers[li][(rng.next() % layers[li].len() as u64) as usize];
                let to = layers[li + 1][(rng.next() % layers[li + 1].len() as u64) as usize];
                ledges.push((from, to, 0.0));
            }
            assert_eq!(
                crossing_count(&layers, &pos, &ledges, &layer_of),
                reference_crossing_count(&layers, &pos, &ledges, &layer_of),
                "case {case}"
            );
        }
    }

    fn perf_fixture(name: &str) -> (Vec<ArrangeNode>, Vec<ArrangeEdge>) {
        let (n, edge_count) = if name == "tree" { (48, 47) } else { (24, 48) };
        let nodes: Vec<_> = (0..n).map(|_| square(100.0, 40.0)).collect();
        let mut rng = Rng(0x5EED_A11);
        let mut pairs = Vec::new();
        if name == "tree" {
            pairs.extend((1..n).map(|v| (((v - 1) / 2) as u32, v as u32)));
        } else {
            while pairs.len() < edge_count {
                let a = (rng.next() % n as u64) as u32;
                let b = (rng.next() % n as u64) as u32;
                if a != b {
                    pairs.push((a, b));
                }
            }
        }
        (nodes, ae(&pairs))
    }

    #[test]
    fn arrange_positions_match_golden_hashes() {
        for (name, expected) in [
            ("tree", 0x9335_4f6f_b123_1aa5),
            ("crossed", 0x8b2e_878a_4d7d_d6e5),
        ] {
            let (nodes, edges) = perf_fixture(name);
            assert_eq!(
                position_hash(&arrange(&nodes, &edges, 42)),
                expected,
                "{name}"
            );
        }
    }

    #[test]
    #[ignore]
    fn arrange_perf_probe() {
        for name in ["tree", "crossed"] {
            let (nodes, edges) = perf_fixture(name);
            for iteration in 0..3 {
                let started = std::time::Instant::now();
                let positions = arrange(&nodes, &edges, 42);
                eprintln!(
                    "arrange_perf name={name} iteration={iteration} elapsed={:?} hash={:016x}",
                    started.elapsed(),
                    position_hash(&positions)
                );
            }
        }
    }
}
