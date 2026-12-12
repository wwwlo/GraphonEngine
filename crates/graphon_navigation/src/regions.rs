//! Distance field и watershed-регионы Recast (этап B, шаги 1–2).
//!
//! Поле дистанций — многоисточниковый Dijkstra от границ непроходимых
//! областей с chamfer-ядром 2-3 (ортогональный шаг = 2, диагональный = 3;
//! единица — половина ячейки, как в Recast), плюс два прохода релаксации.
//! Детерминизм: куча по (дистанция, индекс ячейки).
//!
//! Водораздел: уровни поля обрабатываются сверху вниз; на каждом уровне
//! неприсвоенные ячейки примыкают к чужому региону, либо (если соседей
//! выше уровня нет) становятся семенами новых регионов со спуском вниз
//! по полю (`dist[сосед] <= dist[текущей]` — затопление невозрастающими
//! путями). Далее обязательные фильтры Recast: поглощение non-monotone
//! ячеек (оборонительно — при полной сходимости затопления не остаётся),
//! слияние мелких регионов (`min_area`) в самого крупного соседа,
//! изолированные мелкие регионы обнуляются (nullRegion), граничные флаги.

use std::collections::{BinaryHeap, VecDeque};

/// Chamfer-веса Recast: евклидова оценка в полуячейках.
const CHAMFER_ORTHO: u32 = 2;
const CHAMFER_DIAG: u32 = 3;

/// Мин-куча (дистанция, индекс): детерминированный порядок обхода.
#[derive(PartialEq, Eq)]
struct MinState(u32, usize);
impl PartialOrd for MinState {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for MinState {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        other.0.cmp(&self.0).then_with(|| other.1.cmp(&self.1))
    }
}

/// Многоисточниковое chamfer-поле дистанций (полуячейки, u32::MAX — не
/// проходимо). Источники — проходимые ячейки у непроходимой границы или
/// у края сетки.
pub fn distance_field(walk: &[bool], width: usize, depth: usize) -> Vec<u32> {
    let mut dist = vec![u32::MAX; walk.len()];
    let mut heap = BinaryHeap::new();
    for z in 0..depth as i64 {
        for x in 0..width as i64 {
            let i = z as usize * width + x as usize;
            if !walk[i] {
                continue;
            }
            let at_edge = x == 0 || z == 0 || x + 1 == width as i64 || z + 1 == depth as i64;
            let near_wall = [(1i64, 0), (-1, 0), (0, 1), (0, -1)]
                .iter()
                .any(|&(dx, dz)| !walk[(z + dz) as usize * width + (x + dx) as usize]);
            if at_edge || near_wall {
                dist[i] = 0;
                heap.push(MinState(0, i));
            }
        }
    }
    let relax = |dist: &mut Vec<u32>, from: usize, d: u32, push: &mut dyn FnMut(u32, usize)| {
        let (x, z) = (from % width, from / width);
        for dz in -1i64..=1 {
            for dx in -1i64..=1 {
                if dx == 0 && dz == 0 {
                    continue;
                }
                let (nx, nz) = (x as i64 + dx, z as i64 + dz);
                if nx < 0 || nz < 0 || nx >= width as i64 || nz >= depth as i64 {
                    continue;
                }
                let ni = nz as usize * width + nx as usize;
                if !walk[ni] {
                    continue;
                }
                let nd = d + if dx == 0 || dz == 0 {
                    CHAMFER_ORTHO
                } else {
                    CHAMFER_DIAG
                };
                if nd < dist[ni] {
                    dist[ni] = nd;
                    push(nd, ni);
                }
            }
        }
    };
    // Dijkstra по chamfer-весам.
    while let Some(MinState(d, i)) = heap.pop() {
        if d > dist[i] {
            continue;
        }
        relax(&mut dist, i, d, &mut |nd, ni| heap.push(MinState(nd, ni)));
    }
    // Два прохода релаксации (как у Recast) — добирают хвосты.
    for _ in 0..2 {
        for i in 0..walk.len() {
            if !walk[i] || dist[i] == u32::MAX {
                continue;
            }
            let d = dist[i];
            relax(&mut dist, i, d, &mut |nd, ni| {
                let _ = nd;
                let _ = ni;
            });
        }
    }
    dist
}

/// Результат водораздела: id региона на ячейку (0 — не проходима либо
/// nullRegion), число живых регионов (ids всегда плотные 1..=count),
/// граничные флаги (ячейка у чужого региона/препятствия/края сетки).
#[derive(Clone, Debug)]
pub struct Regions {
    pub id: Vec<u32>,
    pub count: u32,
    pub border: Vec<bool>,
}

/// Водораздел + фильтры Recast. `min_area` — минимальная площадь региона
/// (ячейки); меньшие сливаются в самого крупного соседа, изолированные
/// мелкие обнуляются. Связность ячеек гейтится по высоте: соседи с
/// |Δпола| > climb — чужие (платформа на столбах не сливается с полом
/// в один регион, как острова v1).
pub fn build_regions(
    walk: &[bool],
    dist: &[u32],
    width: usize,
    depth: usize,
    min_area: u32,
    floors: &[Option<f32>],
    climb: f32,
) -> Regions {
    let n = walk.len();
    let mut reg = vec![0u32; n];
    let mut next_id = 1u32;
    // Связность соседей: проходимость + уклон в пределах climb.
    let linked = |a: usize, b: usize| -> bool {
        walk[a]
            && walk[b]
            && match (floors[a], floors[b]) {
                (Some(fa), Some(fb)) => (fa - fb).abs() <= climb,
                _ => false,
            }
    };
    // Ячейки по уровням дистанции (убывание), в уровне — по индексу.
    let mut order: Vec<usize> = (0..n).filter(|&i| walk[i]).collect();
    order.sort_by(|&a, &b| dist[b].cmp(&dist[a]).then_with(|| a.cmp(&b)));

    let neigh4 = |c: usize| {
        let (x, z) = (c % width, c / width);
        let mut out = [usize::MAX; 4];
        let mut k = 0;
        for (dx, dz) in [(1i64, 0), (-1, 0), (0, 1), (0, -1)] {
            let (nx, nz) = (x as i64 + dx, z as i64 + dz);
            if nx >= 0 && nz >= 0 && nx < width as i64 && nz < depth as i64 {
                out[k] = nz as usize * width + nx as usize;
            }
            k += 1;
        }
        out
    };

    // Затопление вниз по полю (4-связность: бассейны сходятся только
    // через общие рёбра — диагональные «шахматки» и разрывы границ у
    // углов препятствий невозможны, контур всегда замыкается).
    let flood = |reg: &mut Vec<u32>, queue: &mut VecDeque<usize>| {
        while let Some(c) = queue.pop_front() {
            for nb in neigh4(c) {
                if nb == usize::MAX || !linked(c, nb) || reg[nb] != 0 {
                    continue;
                }
                if dist[nb] <= dist[c] {
                    reg[nb] = reg[c];
                    queue.push_back(nb);
                }
            }
        }
    };

    let mut i = 0;
    while i < order.len() {
        let lvl = dist[order[i]];
        let mut j = i;
        while j < order.len() && dist[order[j]] == lvl {
            j += 1;
        }
        let level_cells = &order[i..j];
        // Примыкание к чужим регионам + спуск, до полной сходимости уровня.
        loop {
            let mut expanded = false;
            let mut queue: VecDeque<usize> = VecDeque::new();
            for &c in level_cells {
                if reg[c] != 0 {
                    continue;
                }
                for nb in neigh4(c) {
                    if nb != usize::MAX && linked(c, nb) && reg[nb] != 0 {
                        reg[c] = reg[nb];
                        queue.push_back(c);
                        expanded = true;
                        break;
                    }
                }
            }
            flood(&mut reg, &mut queue);
            if !expanded {
                break;
            }
        }
        // Семена: оставшиеся ячейки уровня без соседей выше — локальные
        // максимумы. Каждое семя немедленно затапливает свою котловину
        // (иначе плато породила бы регион на каждую ячейку).
        for &c in level_cells {
            if reg[c] != 0 {
                continue;
            }
            let is_max = neigh4(c)
                .iter()
                .all(|&nb| nb == usize::MAX || !linked(c, nb) || dist[nb] <= lvl);
            if is_max {
                reg[c] = next_id;
                next_id += 1;
                let mut queue: VecDeque<usize> = VecDeque::from([c]);
                flood(&mut reg, &mut queue);
            }
        }
        i = j;
    }

    // Non-monotone (оборонительно: при полной сходимости не остаётся) —
    // поглощение соседом: максимальная дистанция соседа (ближе к
    // водоразделу), tie — минимальный id.
    for c in 0..n {
        if !walk[c] || reg[c] != 0 {
            continue;
        }
        let mut best: Option<(u32, std::cmp::Reverse<u32>)> = None;
        for nb in neigh4(c) {
            if nb == usize::MAX || !linked(c, nb) || reg[nb] == 0 {
                continue;
            }
            let cand = (dist[nb], std::cmp::Reverse(reg[nb]));
            if best.map_or(true, |b| cand > b) {
                best = Some(cand);
            }
        }
        if let Some((_, std::cmp::Reverse(r))) = best {
            reg[c] = r;
        } else {
            // Компонента из одной ячейки — семя сами себе.
            reg[c] = next_id;
            next_id += 1;
        }
    }

    // Диагональный стежок: шашечка 2×2 {L,R,R,L} рвёт связность порталов
    // (клетки региона встречаются только в углу — полигоны того же региона
    // после разреза контуров сойдутся в точку, A* через точку не ходит).
    // Обе клетки диагонали переводятся в регион побочной пары — связность
    // восстанавливается через общее ребро. Несколько проходов: правка
    // может родить шашечку соседней.
    for _ in 0..4 {
        let mut changed = false;
        for z in 0..depth as i64 - 1 {
            for x in 0..width as i64 - 1 {
                let a = reg[z as usize * width + x as usize];
                let b = reg[z as usize * width + x as usize + 1];
                let c = reg[(z as usize + 1) * width + x as usize];
                let d = reg[(z as usize + 1) * width + x as usize + 1];
                if a != 0 && a == d && b != 0 && b == c && a != b {
                    reg[z as usize * width + x as usize] = b;
                    reg[(z as usize + 1) * width + x as usize + 1] = b;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }

    // Слияние мелких регионов в самого крупного соседа; изолированные
    // мелкие — nullRegion (ячейки с id 0, как у Recast).
    let mut area = vec![0u32; next_id as usize];
    for &r in &reg {
        area[r as usize] += 1;
    }
    let mut nulled = vec![false; next_id as usize];
    loop {
        let small = (1..next_id).find(|&r| !nulled[r as usize] && area[r as usize] < min_area);
        let Some(s) = small else { break };
        // Кандидат: максимум площади соседа, tie — минимальный id.
        let mut best: Option<(u32, std::cmp::Reverse<u32>)> = None;
        for c in 0..n {
            if reg[c] != s {
                continue;
            }
            let (x, z) = (c % width, c / width);
            for (dx, dz) in [(1i64, 0), (-1, 0), (0, 1), (0, -1)] {
                let (nx, nz) = (x as i64 + dx, z as i64 + dz);
                if nx < 0 || nz < 0 || nx >= width as i64 || nz >= depth as i64 {
                    continue;
                }
                let nb = nz as usize * width + nx as usize;
                if !linked(c, nb) {
                    continue;
                }
                let r = reg[nb];
                if r == s || r == 0 || nulled[r as usize] {
                    continue;
                }
                let cand = (area[r as usize], std::cmp::Reverse(r));
                match best {
                    Some(b) if b >= cand => {}
                    _ => best = Some(cand),
                }
            }
        }
        match best {
            Some((_, std::cmp::Reverse(t))) => {
                for r in reg.iter_mut() {
                    if *r == s {
                        *r = t;
                    }
                }
                area[t as usize] += area[s as usize];
                area[s as usize] = 0;
                nulled[s as usize] = true;
            }
            None => {
                nulled[s as usize] = true;
                area[s as usize] = 0;
            }
        }
    }

    // Плотная перенумерация живых регионов (сканирование по ячейкам —
    // детерминированно), nullRegion остаётся 0.
    let mut remap = vec![0u32; next_id as usize];
    let mut count = 0u32;
    for &r in &reg {
        if r == 0 || nulled[r as usize] {
            continue;
        }
        if remap[r as usize] == 0 {
            count += 1;
            remap[r as usize] = count;
        }
    }
    let mut id = vec![0u32; n];
    for (i, r) in reg.iter().enumerate() {
        id[i] = remap[*r as usize];
    }

    // Граничные флаги: 4-сосед чужого региона/препятствия/края сетки.
    let mut border = vec![false; n];
    for c in 0..n {
        if id[c] == 0 {
            continue;
        }
        let (x, z) = (c % width, c / width);
        for (dx, dz) in [(1i64, 0), (-1, 0), (0, 1), (0, -1)] {
            let (nx, nz) = (x as i64 + dx, z as i64 + dz);
            if nx < 0
                || nz < 0
                || nx >= width as i64
                || nz >= depth as i64
                || id[nz as usize * width + nx as usize] != id[c]
            {
                border[c] = true;
                break;
            }
        }
    }
    Regions { id, count, border }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Прямоугольная карта: внутри `walk_rect` проходимо, вокруг — стена.
    fn walled(w: usize, d: usize, x0: usize, z0: usize, x1: usize, z1: usize) -> Vec<bool> {
        let mut walk = vec![false; w * d];
        for z in z0..z1 {
            for x in x0..x1 {
                walk[z * w + x] = true;
            }
        }
        walk
    }

    #[test]
    fn distance_field_chamfer_values() {
        // 9×9, проходим внутренний 7×7: кольцо у стены = 0, центр = 6
        // (три ортогональных шага × 2 полуячейки).
        let walk = walled(9, 9, 1, 1, 8, 8);
        let dist = distance_field(&walk, 9, 9);
        let floors: Vec<Option<f32>> = walk.iter().map(|&b| b.then_some(0.0)).collect();
        assert_eq!(dist[1 * 9 + 1], 0, "угол комнаты — граница");
        assert_eq!(dist[4 * 9 + 4], 6, "центр: 3 шага × 2");
        assert_eq!(dist[0], u32::MAX, "стена — MAX");
        // Диагональ от стены: (2,2) — одна диагональ + … центр дальше;
    }

    #[test]
    fn watershed_split_rooms_by_wall() {
        // Две комнаты 6×6, разделённые колонной стен на всю глубину.
        let mut walk = vec![false; 16 * 16];
        for z in 1..15 {
            for x in 1..7 {
                walk[z * 16 + x] = true;
            }
            for x in 9..15 {
                walk[z * 16 + x] = true;
            }
        }
        let dist = distance_field(&walk, 16, 16);
        let floors: Vec<Option<f32>> = walk.iter().map(|&b| b.then_some(0.0)).collect();
        let r = build_regions(&walk, &dist, 16, 16, 1, &floors, 0.4);
        assert_eq!(r.count, 2, "разделённые комнаты — разные регионы");
        assert_eq!(r.id[7 * 16 + 3], r.id[14 * 16 + 2], "комната — один регион");
        assert_ne!(r.id[7 * 16 + 3], r.id[7 * 16 + 11], "комнаты различны");
    }

    #[test]
    fn watershed_door_makes_two_basins() {
        // Две комнаты с дверью: каждая — свой бассейн водораздела
        // (регионы ≠ компоненты связности; дверь станет порталом между
        // полигонами на этапе контуров). Это норма Recast.
        let mut walk = vec![false; 16 * 16];
        for z in 1..15 {
            for x in 1..15 {
                if (7..=8).contains(&x) && !(7..=8).contains(&z) {
                    continue;
                }
                walk[z * 16 + x] = true;
            }
        }
        let dist = distance_field(&walk, 16, 16);
        let floors: Vec<Option<f32>> = walk.iter().map(|&b| b.then_some(0.0)).collect();
        let r = build_regions(&walk, &dist, 16, 16, 1, &floors, 0.4);
        assert_eq!(r.count, 2, "две комнаты — два бассейна: {}", r.count);
        // Но с порогом больше площади комнат комнаты сливаются.
        let m = build_regions(&walk, &dist, 16, 16, 400, &floors, 0.4);
        assert_eq!(m.count, 0, "вся компонента мельче порога — null");
    }

    #[test]
    fn small_regions_merge_into_largest() {
        // Зал 20×8 с барьером посередине (x∈11..13, z∈2..8) и проходом
        // снизу (z∈8..10): два лепестка со своими максимумами поля,
        // соединённые перешейком — два региона.
        let mut walk = vec![false; 24 * 12];
        for z in 2..10 {
            for x in 2..22 {
                walk[z * 24 + x] = true;
            }
        }
        for z in 2..8 {
            for x in 11..13 {
                walk[z * 24 + x] = false;
            }
        }
        let dist = distance_field(&walk, 24, 12);
        let floors: Vec<Option<f32>> = walk.iter().map(|&b| b.then_some(0.0)).collect();
        let split = build_regions(&walk, &dist, 24, 12, 1, &floors, 0.4);
        assert_eq!(split.count, 2, "два лепестка: {}", split.count);
        // Порог 100: лепесток (~70 ячеек) мельче — сливается в соседа,
        // тот вырастает и живёт. Итог — один регион.
        let merged = build_regions(&walk, &dist, 24, 12, 100, &floors, 0.4);
        assert_eq!(merged.count, 1, "порог 100 сливает пару: {}", merged.count);
        // Порог выше всей компоненты (~148) — обнуление всего (Recast:
        // компонента целиком мельче minArea исчезает).
        let gone = build_regions(&walk, &dist, 24, 12, 200, &floors, 0.4);
        assert_eq!(gone.count, 0, "порог 200 обнуляет компоненту");
    }

    #[test]
    fn tiny_island_nulled() {
        // Островок 2×2 посреди стены — меньше min_area, соседей нет.
        let walk = walled(9, 9, 3, 3, 5, 5);
        let dist = distance_field(&walk, 9, 9);
        let floors: Vec<Option<f32>> = walk.iter().map(|&b| b.then_some(0.0)).collect();
        let r = build_regions(&walk, &dist, 9, 9, 20, &floors, 0.4);
        assert_eq!(r.count, 0, "мелкий изолированный остров — nullRegion");
        assert!(r.id.iter().all(|&x| x == 0));
    }

    #[test]
    fn determinism_two_runs_identical() {
        let mut walk = vec![false; 32 * 32];
        // Псевдослучайная «пещера» из LCG — детерминированно.
        let mut seed = 0x12345678u32;
        let mut next = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            seed >> 16
        };
        for z in 1..31 {
            for x in 1..31 {
                walk[z * 32 + x] = next() % 5 != 0;
            }
        }
        let dist = distance_field(&walk, 32, 32);
        let floors: Vec<Option<f32>> = walk.iter().map(|&b| b.then_some(0.0)).collect();
        let a = build_regions(&walk, &dist, 32, 32, 8, &floors, 0.4);
        let b = build_regions(&walk, &dist, 32, 32, 8, &floors, 0.4);
        assert_eq!(a.id, b.id, "детерминизм водораздела");
        assert_eq!(a.count, b.count);
    }

    #[test]
    fn border_flags_mark_frontier() {
        let walk = walled(9, 9, 1, 1, 8, 8);
        let dist = distance_field(&walk, 9, 9);
        let floors: Vec<Option<f32>> = walk.iter().map(|&b| b.then_some(0.0)).collect();
        let r = build_regions(&walk, &dist, 9, 9, 1, &floors, 0.4);
        assert!(r.border[1 * 9 + 1], "кольцо у стены — граница");
        assert!(!r.border[4 * 9 + 4], "центр — не граница");
    }
}
