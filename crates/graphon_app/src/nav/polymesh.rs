//! Полимеш Recast (этап B, шаг 4): дырки бриджем во внешнюю петлю,
//! ear-clipping триангуляция, жадное слияние треугольников в выпуклые
//! полигоны (потолок вершин — [`MAX_POLY_VERTS`]), соседство по общим
//! рёбрам, острова — обходом в ширину.
//!
//! Все вычисления — в целочисленных координатах углов сетки (i32): кроссы
//! и площади точны (i64), вырожденные случаи детерминированны. Бридж даёт
//! «прорезь» нулевой ширины: копии концов моста — отдельные вершины,
//! ушная клипса их как ушные вершины не берёт (вырожденный кросс), а
//! слияние через прорезь невозможно (вершины не общие).

use std::collections::HashMap;

use super::contours::ContourLoop;

/// Потолок вершин полигона (как DT_VERTS_PER_POLYGON у Detour).
pub const MAX_POLY_VERTS: usize = 6;

/// Полимеш: вершины в углах сетки + выпуклые полигоны.
#[derive(Clone, Debug)]
pub struct Polymesh {
    /// Вершины (координаты углов сетки cx, cz).
    pub verts: Vec<(i32, i32)>,
    /// Полигоны CCW (индексы в verts, ≤ MAX_POLY_VERTS штук).
    pub polys: Vec<Vec<u32>>,
    /// Соседний полигон за ребром e (u32::MAX — граница сетки/препятствие).
    pub adj: Vec<Vec<u32>>,
    /// Регион полигона (watershed).
    pub regions: Vec<u32>,
    /// Остров каждого полигона + их число.
    pub islands: Vec<u32>,
    pub island_count: u32,
}

/// Построение полимеша из контуров всех регионов. Плоские петли используют
/// кратчайшую диагональ; наклонные сохраняют высотные образцы и старый порядок.
pub fn build_polymesh(loops: &[ContourLoop]) -> Polymesh {
    // Группировка по регионам: внешние петли и их дырки.
    let mut by_region: HashMap<u32, (Vec<&ContourLoop>, Vec<&ContourLoop>)> = HashMap::new();
    for l in loops {
        let (outers, holes) = by_region.entry(l.region).or_default();
        if l.hole {
            holes.push(l);
        } else {
            outers.push(l);
        }
    }
    let mut region_ids: Vec<u32> = by_region.keys().copied().collect();
    region_ids.sort_unstable();

    let mut verts: Vec<(i32, i32)> = Vec::new();
    let mut vert_id = HashMap::<(i32, i32), u32>::new();
    let mut polys: Vec<Vec<u32>> = Vec::new();
    let mut poly_region: Vec<u32> = Vec::new();

    for r in region_ids {
        let (outers, mut holes) = by_region.remove(&r).unwrap();
        for outer in outers {
            // Дырки этой петле (любая вершина строго внутри), детерминированно.
            holes.sort_by_key(|h| {
                let (minx, minz) = h
                    .pts
                    .iter()
                    .fold((i32::MAX, i32::MAX), |(ax, az), &(x, z)| {
                        (ax.min(x), az.min(z))
                    });
                (minx, minz)
            });
            let mut my_holes: Vec<&ContourLoop> = Vec::new();
            let mut rest: Vec<&ContourLoop> = Vec::new();
            for h in holes {
                if h.pts.iter().any(|&p| point_in_poly(p, &outer.pts)) {
                    my_holes.push(h);
                } else {
                    rest.push(h);
                }
            }
            holes = rest;

            let woven = weave(&outer.pts, &my_holes);
            let flat_loop = outer.flat && my_holes.iter().all(|hole| hole.flat);
            let tris = ear_clip_impl(&woven, flat_loop);
            for t in &tris {
                let (a, b, c) = (
                    woven[t[0] as usize],
                    woven[t[1] as usize],
                    woven[t[2] as usize],
                );
                if cross2(a, b, c) == 0 {
                    continue;
                }
                let g: Vec<u32> = t
                    .iter()
                    .map(|&li| {
                        *vert_id.entry(woven[li as usize]).or_insert_with(|| {
                            verts.push(woven[li as usize]);
                            (verts.len() - 1) as u32
                        })
                    })
                    .collect();
                polys.push(g);
                poly_region.push(r);
            }
        }
        // Дырка без внешней петли (не должно случаться) — молча пропадает.
    }

    let (polys, adj, poly_region) = merge_polys(polys, poly_region, &verts);
    let (islands, island_count) = build_islands(&polys, &adj);
    Polymesh {
        verts,
        polys,
        adj,
        regions: poly_region,
        islands,
        island_count,
    }
}

/// Сплетение: внешняя петля (CCW) + дырки (CW) в одну слабо-простую
/// петлю формы «кейхол» (как rcMergeContours у Recast): внешний цикл
/// проходится целиком (площадь сохраняется), дырка встраивается шипом
/// нулевой ширины из вершины моста O и обратно в неё. Общая вершина
/// петель (нулевая ширина кольца у препятствия) — вырожденный мост:
/// вершина дырки не дублируется (её роль играют копии концов моста),
/// конец хвоста сдвигается на oi+1 — смежных дубликатов нет, ушная
/// клипса стабильна. Мосты — кратчайшие пары с проверкой ОБОИХ ног
/// шипа на пересечения с кольцами и уже взятыми мостами.
fn weave(outer: &[(i32, i32)], holes: &[&ContourLoop]) -> Vec<(i32, i32)> {
    if holes.is_empty() {
        return outer.to_vec();
    }
    let n = outer.len();
    let mut positions: Vec<(i32, i32)> = Vec::new();
    let push = |positions: &mut Vec<(i32, i32)>, p: (i32, i32)| positions.push(p);
    // Все кольца — для проверок пересечений.
    let all_rings: Vec<Vec<(i32, i32)>> = std::iter::once(outer.to_vec())
        .chain(holes.iter().map(|h| h.pts.clone()))
        .collect();
    // Мост для каждой дырки: (oi, hj, hi, h_eq_o).
    let mut chosen: Vec<(usize, usize, usize, bool)> = Vec::new();
    let mut taken: Vec<((i32, i32), (i32, i32))> = Vec::new();
    let mut used_oi: Vec<usize> = Vec::new();
    'holes: for (hi, h) in holes.iter().enumerate() {
        let hole = &h.pts;
        let m = hole.len();
        let mut cands: Vec<(i64, usize, usize)> = Vec::new();
        for (oi, &o) in outer.iter().enumerate() {
            for hj in 0..m {
                let d = (o.0 as i64 - hole[hj].0 as i64).pow(2)
                    + (o.1 as i64 - hole[hj].1 as i64).pow(2);
                cands.push((d, oi, hj));
            }
        }
        cands.sort_unstable();
        let mut picked: Option<(usize, usize, bool)> = None;
        'cand: for &(_, oi, hj) in &cands {
            if used_oi.contains(&oi) {
                continue;
            }
            let a = outer[oi];
            let b = hole[hj];
            let h_eq_o = a == b;
            // Обе ноги шипа: O→H и h_{j-1}→O.
            let leg2 = (hole[(hj + m - 1) % m], a);
            if !h_eq_o {
                for ring in &all_rings {
                    if crosses_any(a, b, &ring_edges(ring)) {
                        continue 'cand;
                    }
                }
                if taken.iter().any(|&(c, d)| segments_cross(a, b, c, d)) {
                    continue 'cand;
                }
            }
            if leg2.0 != leg2.1 {
                for ring in &all_rings {
                    if crosses_any(leg2.0, leg2.1, &ring_edges(ring)) {
                        continue 'cand;
                    }
                }
                if taken
                    .iter()
                    .any(|&(c, d)| segments_cross(leg2.0, leg2.1, c, d))
                {
                    continue 'cand;
                }
            }
            picked = Some((oi, hj, h_eq_o));
            break;
        }
        let Some((oi, hj, h_eq_o)) = picked else {
            log::warn!("navmesh/polymesh: дырка без моста — пропущена");
            continue 'holes;
        };
        if !h_eq_o {
            taken.push((outer[oi], hole[hj]));
            taken.push((hole[(hj + m - 1) % m], outer[oi]));
        }
        used_oi.push(oi);
        chosen.push((oi, hj, hi, h_eq_o));
    }
    chosen.sort_by_key(|&(oi, _, _, _)| oi);
    let mut prev = 0usize; // начало очередного куска внешней петли
    for &(oi, hj, hi, h_eq_o) in &chosen {
        let hole = &holes[hi].pts;
        // Кусок внешней петли [prev, oi).
        for &p in &outer[prev..oi] {
            push(&mut positions, p);
        }
        // Шип: копия O; обход дырки; копия H. При h_eq_o вершина hj
        // представлена копиями — её не дублируем в обходе.
        push(&mut positions, outer[oi]);
        let rot: Vec<(i32, i32)> = if h_eq_o {
            hole[(hj + 1)..]
                .iter()
                .chain(&hole[..hj])
                .copied()
                .collect()
        } else {
            hole[hj..].iter().chain(&hole[..hj]).copied().collect()
        };
        for p in rot {
            push(&mut positions, p);
        }
        push(&mut positions, hole[hj]);
        prev = oi + usize::from(h_eq_o);
    }
    // Хвост внешней петли.
    for &p in &outer[prev..] {
        push(&mut positions, p);
    }
    let _ = n;
    positions
}

/// Рёбра замкнутого кольца точек.
fn ring_edges(pts: &[(i32, i32)]) -> Vec<((i32, i32), (i32, i32))> {
    (0..pts.len())
        .map(|i| (pts[i], pts[(i + 1) % pts.len()]))
        .collect()
}

/// Строгое пересечение отрезков (касания концами — не пересечение; i64).
fn segments_cross(a: (i32, i32), b: (i32, i32), c: (i32, i32), d: (i32, i32)) -> bool {
    let cross = |o: (i32, i32), p: (i32, i32), q: (i32, i32)| -> i64 {
        (p.0 as i64 - o.0 as i64) * (q.1 as i64 - o.1 as i64)
            - (p.1 as i64 - o.1 as i64) * (q.0 as i64 - o.0 as i64)
    };
    cross(a, b, c) * cross(a, b, d) < 0 && cross(c, d, a) * cross(c, d, b) < 0
}

/// Пересекает ли отрезок ab какое-либо из рёбер (строго).
fn crosses_any(a: (i32, i32), b: (i32, i32), edges: &[((i32, i32), (i32, i32))]) -> bool {
    edges.iter().any(|&(c, d)| segments_cross(a, b, c, d))
}

/// Point-in-polygon (луч в +x, чётность; i64-точность).
fn point_in_poly(p: (i32, i32), poly: &[(i32, i32)]) -> bool {
    let mut inside = false;
    let n = poly.len();
    for i in 0..n {
        let (a, b) = (poly[i], poly[(i + 1) % n]);
        if (a.1 > p.1) != (b.1 > p.1) {
            // x пересечения > p.x ⇔ …(без деления, со знаком знаменателя)
            let lhs = (p.0 as i64 - a.0 as i64) * (b.1 as i64 - a.1 as i64);
            let rhs = (p.1 as i64 - a.1 as i64) * (b.0 as i64 - a.0 as i64);
            let gt = if b.1 > a.1 { lhs < rhs } else { lhs > rhs };
            if gt {
                inside = !inside;
            }
        }
    }
    inside
}

/// 2D-кросс (i64, точный): > 0 — c левее a→b (CCW в x,z).
fn cross2(a: (i32, i32), b: (i32, i32), c: (i32, i32)) -> i64 {
    (b.0 as i64 - a.0 as i64) * (c.1 as i64 - a.1 as i64)
        - (b.1 as i64 - a.1 as i64) * (c.0 as i64 - a.0 as i64)
}

/// Ear-clipping триангуляция слабо-простой петли (CCW; при CW — разворот).
/// Как в Recast, из всех допустимых ушей выбирается кратчайшая диагональ.
/// Нулевые вершины снимаются без треугольника, а не превращаются в веер.
/// Возвращает треугольники локальных индексов.
#[cfg(test)]
fn ear_clip(positions: &[(i32, i32)]) -> Vec<[u32; 3]> {
    ear_clip_impl(positions, true)
}

fn ear_clip_impl(positions: &[(i32, i32)], flat_loop: bool) -> Vec<[u32; 3]> {
    let mut pts: Vec<(i32, i32)> = positions.to_vec();
    let mut area = 0i64;
    for i in 0..pts.len() {
        let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
        area += a.0 as i64 * b.1 as i64 - b.0 as i64 * a.1 as i64;
    }
    let reversed = area < 0;
    if reversed {
        pts.reverse();
    }
    let n = pts.len();
    let mut alive = vec![true; n];
    let mut remaining = n;
    let mut tris = Vec::new();
    while remaining > 3 {
        let mut best: Option<(i64, usize, usize, usize)> = None;
        for i in 0..n {
            if !alive[i] {
                continue;
            }
            let mut p = i;
            loop {
                p = (p + n - 1) % n;
                if alive[p] {
                    break;
                }
            }
            let mut q = i;
            loop {
                q = (q + 1) % n;
                if alive[q] {
                    break;
                }
            }
            let (a, b, c) = (pts[p], pts[i], pts[q]);
            if cross2(a, b, c) <= 0 {
                continue; // не ухо (вкл. вырожденные от копий моста)
            }
            let mut blocked = false;
            for j in 0..n {
                if !alive[j] || j == p || j == i || j == q {
                    continue;
                }
                let x = pts[j];
                if cross2(a, b, x) > 0 && cross2(b, c, x) > 0 && cross2(c, a, x) > 0 {
                    blocked = true;
                    break;
                }
            }
            if blocked {
                continue;
            }
            let diagonal = (a.0 as i64 - c.0 as i64).pow(2) + (a.1 as i64 - c.1 as i64).pow(2);
            let replace = match best {
                None => true,
                Some((best_diagonal, ..)) => flat_loop && diagonal < best_diagonal,
            };
            if replace {
                best = Some((diagonal, p, i, q));
            }
        }
        if let Some((_, p, i, q)) = best {
            tris.push([p as u32, i as u32, q as u32]);
            alive[i] = false;
            remaining -= 1;
            continue;
        }

        // Коллинеарная середина или совпадающий с соседом угол не несут
        // площади. Удаляем по одному и повторяем поиск нормального уха.
        let mut pruned = false;
        for i in 0..n {
            if !alive[i] {
                continue;
            }
            let mut p = i;
            loop {
                p = (p + n - 1) % n;
                if alive[p] {
                    break;
                }
            }
            let mut q = i;
            loop {
                q = (q + 1) % n;
                if alive[q] {
                    break;
                }
            }
            let (a, b, c) = (pts[p], pts[i], pts[q]);
            let between = (b.0 as i64 - a.0 as i64) * (b.0 as i64 - c.0 as i64)
                + (b.1 as i64 - a.1 as i64) * (b.1 as i64 - c.1 as i64)
                <= 0;
            if flat_loop && cross2(a, b, c) == 0 && between {
                alive[i] = false;
                remaining -= 1;
                pruned = true;
                break;
            }
        }
        if pruned {
            continue;
        }

        // Действительно неподдерживаемый самопересекающийся остаток: старая
        // аварийная ветка остаётся последней защитой от потери покрытия.
        log::warn!("navmesh/polymesh: ear clip дегенерат, веер");
        let chain: Vec<usize> = (0..n).filter(|&i| alive[i]).collect();
        for w in 1..chain.len() - 1 {
            tris.push([chain[0] as u32, chain[w] as u32, chain[w + 1] as u32]);
        }
        break;
    }
    let last: Vec<usize> = (0..n).filter(|&i| alive[i]).collect();
    if last.len() == 3 {
        tris.push([last[0] as u32, last[1] as u32, last[2] as u32]);
    }
    if reversed {
        for t in &mut tris {
            let [a, b, c] = *t;
            // Индексы возвращаем в исходном массиве. Смена направления петли
            // уже учтена ремапом, поэтому порядок вершин треугольника сохраняем.
            *t = [
                (n - 1 - a as usize) as u32,
                (n - 1 - b as usize) as u32,
                (n - 1 - c as usize) as u32,
            ];
        }
    }
    tris
}

/// Жадное слияние треугольников в выпуклые полигоны (потолок вершин).
/// `regions` переставляется вместе с полигонами (swap_remove зеркально).
fn merge_polys(
    polys: Vec<Vec<u32>>,
    regions: Vec<u32>,
    verts: &[(i32, i32)],
) -> (Vec<Vec<u32>>, Vec<Vec<u32>>, Vec<u32>) {
    let mut polys = polys;
    let mut regions = regions;
    loop {
        let mut edges: HashMap<(u32, u32), (usize, usize)> = HashMap::new();
        let mut found: Option<(usize, usize, Vec<u32>)> = None;
        'outer: for (pi, p) in polys.iter().enumerate() {
            for e in 0..p.len() {
                let key = if p[e] < p[(e + 1) % p.len()] {
                    (p[e], p[(e + 1) % p.len()])
                } else {
                    (p[(e + 1) % p.len()], p[e])
                };
                if let Some(&(qi, _qe)) = edges.get(&key) {
                    if regions[pi] != regions[qi] {
                        continue;
                    }
                    if let Some(merged) = try_merge(&polys[pi], &polys[qi], key, verts) {
                        found = Some((pi, qi, merged));
                        break 'outer;
                    }
                } else {
                    edges.insert(key, (pi, e));
                }
            }
        }
        let Some((pi, qi, merged)) = found else { break };
        polys[pi] = merged;
        polys.swap_remove(qi);
        regions.swap_remove(qi);
    }
    // Финальное соседство.
    let mut edges: HashMap<(u32, u32), (usize, usize)> = HashMap::new();
    let mut adj: Vec<Vec<u32>> = Vec::with_capacity(polys.len());
    for p in &polys {
        adj.push(vec![u32::MAX; p.len()]);
    }
    for (pi, p) in polys.iter().enumerate() {
        for e in 0..p.len() {
            let key = if p[e] < p[(e + 1) % p.len()] {
                (p[e], p[(e + 1) % p.len()])
            } else {
                (p[(e + 1) % p.len()], p[e])
            };
            if let Some(&(qi, qe)) = edges.get(&key) {
                adj[pi][e] = qi as u32;
                adj[qi][qe] = pi as u32;
            } else {
                edges.insert(key, (pi, e));
            }
        }
    }
    (polys, adj, regions)
}

/// Слияние двух полигонов по общему ребру key=(a,b). Общее ребро идёт
/// навстречу (pp: a→b, qq: b→a — или зеркально, тогда полигоны меняются
/// местами; формула одна). Возвращает вершины объединения, если оно
/// выпукло и не превышает потолок.
fn try_merge(p: &[u32], q: &[u32], key: (u32, u32), verts: &[(i32, i32)]) -> Option<Vec<u32>> {
    let (a, b) = key;
    let has_edge = |poly: &[u32], from: u32, to: u32| -> Option<usize> {
        (0..poly.len()).position(|i| poly[i] == from && poly[(i + 1) % poly.len()] == to)
    };
    let (pp, pa, qq, qb) = match (has_edge(p, a, b), has_edge(q, b, a)) {
        (Some(pa), Some(qb)) => (p, pa, q, qb),
        _ => match (has_edge(p, b, a), has_edge(q, a, b)) {
            (Some(pb), Some(qa)) => (q, qa, p, pb),
            _ => return None,
        },
    };
    // merged = a, (длинная цепь qq от a к b, минуя прямое ребро), b,
    // (длинная цепь pp от b к a). Обе грани CCW — объединение CCW.
    let mut merged: Vec<u32> = Vec::with_capacity(p.len() + q.len() - 2);
    merged.push(a);
    // qq идёт b→a (ребро в qb): сразу после qb стоит a — пропускаем его,
    // идём до b (не включая).
    let mut j = (qb + 1) % qq.len();
    while j != qb {
        if qq[j] != a {
            merged.push(qq[j]);
        }
        j = (j + 1) % qq.len();
    }
    merged.push(b);
    // pp идёт a→b (ребро в pa): сразу после pa стоит b — пропускаем его,
    // идём до a (не включая).
    let mut i = (pa + 1) % pp.len();
    while i != pa {
        if pp[i] != b {
            merged.push(pp[i]);
        }
        i = (i + 1) % pp.len();
    }
    if merged.len() > MAX_POLY_VERTS {
        return None;
    }
    // Выпуклость: все кроссы ≥ 0 (коллинеарность допустима).
    let pos = |v: u32| verts[v as usize];
    for k in 0..merged.len() {
        let (x, y, z) = (
            pos(merged[(k + merged.len() - 1) % merged.len()]),
            pos(merged[k]),
            pos(merged[(k + 1) % merged.len()]),
        );
        if cross2(x, y, z) < 0 {
            return None;
        }
    }
    Some(merged)
}

/// Острова: обход в ширину по соседству полигонов.
pub(crate) fn build_islands(polys: &[Vec<u32>], adj: &[Vec<u32>]) -> (Vec<u32>, u32) {
    let mut islands = vec![u32::MAX; polys.len()];
    let mut count = 0u32;
    let mut queue = std::collections::VecDeque::new();
    for p in 0..polys.len() {
        if islands[p] != u32::MAX {
            continue;
        }
        islands[p] = count;
        queue.push_back(p);
        while let Some(i) = queue.pop_front() {
            for &nb in &adj[i] {
                if nb != u32::MAX && islands[nb as usize] == u32::MAX {
                    islands[nb as usize] = count;
                    queue.push_back(nb as usize);
                }
            }
        }
        count += 1;
    }
    (islands, count)
}

#[cfg(test)]
mod tests {
    use super::super::contours::trace_contours;
    use super::super::regions::{build_regions, distance_field};
    use super::*;

    fn mesh_of(walk: &[bool], w: usize, d: usize, min_area: u32, eps: f32) -> Polymesh {
        let floors: Vec<Option<f32>> = walk.iter().map(|&b| b.then_some(0.0)).collect();
        let dist = distance_field(walk, w, d);
        let r = build_regions(walk, &dist, w, d, min_area, &floors, 0.4);
        let loops = trace_contours(&r, walk, w, d, eps);
        build_polymesh(&loops)
    }

    fn ring(w: usize, d: usize, x0: usize, z0: usize, x1: usize, z1: usize) -> Vec<bool> {
        let mut walk = vec![false; w * d];
        for z in z0..z1 {
            for x in x0..x1 {
                walk[z * w + x] = true;
            }
        }
        walk
    }

    #[test]
    fn rect_single_quad() {
        let walk = ring(16, 16, 2, 2, 14, 14);
        let m = mesh_of(&walk, 16, 16, 1, 1.3);
        assert_eq!(m.polys.len(), 1, "прямоугольный регион — один полигон");
        assert_eq!(m.polys[0].len(), 4);
        assert_eq!(m.island_count, 1);
    }

    #[test]
    fn ring_hole_bridged_no_zero_corridor() {
        // Кольцо 12×12 с колонной 4×4: триангуляция покрывает площадь
        // кольца; мост не оставляет «коридора» (треугольники не залезают
        // в дырку, покрытие ≈ 12²−4² = 128).
        let mut walk = ring(16, 16, 2, 2, 14, 14);
        for z in 6..10 {
            for x in 6..10 {
                walk[z * 16 + x] = false;
            }
        }
        let m = mesh_of(&walk, 16, 16, 20, 1.3);
        assert!(!m.polys.is_empty());
        for p in &m.polys {
            for &v in p {
                let (x, z) = m.verts[v as usize];
                // Строго внутри колонны (граница — ок: RDP-скосы).
                let inside_hole =
                    (7..10).contains(&(x as usize)) && (7..10).contains(&(z as usize));
                assert!(!inside_hole, "вершина внутри дырки: {v}");
            }
        }
        let area: f64 = m
            .polys
            .iter()
            .map(|p| {
                let mut a = 0i64;
                for i in 0..p.len() {
                    let (x0, z0) = m.verts[p[i] as usize];
                    let (x1, z1) = m.verts[p[(i + 1) % p.len()] as usize];
                    a += x0 as i64 * z1 as i64 - x1 as i64 * z0 as i64;
                }
                a as f64 / 2.0
            })
            .sum();
        assert!((area - 128.0).abs() < 2.5, "площадь покрытия {area} ≈ 128");
    }

    #[test]
    fn nonconvex_merge_rejected() {
        // L-образный регион (квадрат 3×3 без угла) — все полигоны выпуклы.
        let mut walk = ring(6, 6, 1, 1, 4, 4);
        walk[2 * 6 + 2] = false;
        let m = mesh_of(&walk, 6, 6, 1, 1.3);
        for p in &m.polys {
            assert!(p.len() <= MAX_POLY_VERTS);
            for k in 0..p.len() {
                let a = m.verts[p[k] as usize];
                let b = m.verts[p[(k + 1) % p.len()] as usize];
                let c = m.verts[p[(k + 2) % p.len()] as usize];
                assert!(cross2(a, b, c) >= 0, "вогнутый угол в полигоне {p:?}");
            }
        }
    }

    #[test]
    fn two_rooms_share_portal_edges() {
        // Две комнаты с дверью — между полигонами разных регионов есть
        // общие рёбра (порталы), посчитанные с обеих сторон.
        let mut walk = vec![false; 20 * 10];
        for z in 1..9 {
            for x in 1..19 {
                if (9..=10).contains(&x) && !(4..=5).contains(&z) {
                    continue;
                }
                walk[z * 20 + x] = true;
            }
        }
        let m = mesh_of(&walk, 20, 10, 20, 1.3);
        let mut portals = 0;
        for (pi, p) in m.polys.iter().enumerate() {
            for e in 0..p.len() {
                let nb = m.adj[pi][e] as usize;
                if nb >= m.polys.len() {
                    continue;
                }
                if m.regions[pi] != m.regions[nb] {
                    portals += 1;
                }
            }
        }
        assert!(portals > 0, "порталы между регионами есть");
        assert!(portals % 2 == 0, "порталы парные: {portals}");
    }

    #[test]
    fn ear_clip_prefers_shortest_diagonal() {
        let pts = [(0, 0), (100, 0), (100, 1), (0, 2)];
        let tris = ear_clip(&pts);
        assert_eq!(tris[0], [0, 1, 2], "первым срезается ближайшее ухо");
        let conservative = ear_clip_impl(&pts, false);
        assert_eq!(
            conservative[0],
            [3, 0, 1],
            "склоны сохраняют старый порядок"
        );
        let area: i64 = tris
            .iter()
            .map(|t| cross2(pts[t[0] as usize], pts[t[1] as usize], pts[t[2] as usize]))
            .sum();
        assert_eq!(area, 300);
    }

    #[test]
    fn degenerate_contour_vertices_do_not_reach_mesh() {
        for flat in [true, false] {
            let loops = [ContourLoop {
                pts: vec![(0, 0), (0, 0), (2, 0), (2, 0), (2, 2), (0, 2)],
                hard: vec![false; 6],
                hole: false,
                flat,
                region: 1,
            }];
            let m = build_polymesh(&loops);
            let mut area = 0i64;
            for p in &m.polys {
                let unique: std::collections::HashSet<u32> = p.iter().copied().collect();
                assert_eq!(unique.len(), p.len(), "повторные индексы: {p:?}");
                assert!(p.len() >= 3 && p.len() <= MAX_POLY_VERTS);
                for i in 0..p.len() {
                    let a = m.verts[p[i] as usize];
                    let b = m.verts[p[(i + 1) % p.len()] as usize];
                    let c = m.verts[p[(i + 2) % p.len()] as usize];
                    assert!(cross2(a, b, c) >= 0, "вогнутый полигон: {p:?}");
                    area += a.0 as i64 * b.1 as i64 - b.0 as i64 * a.1 as i64;
                }
            }
            assert_eq!(area, 8, "flat={flat}: площадь квадрата сохранена");
        }
    }

    #[test]
    fn clockwise_outer_returns_original_ccw_geometry() {
        let loops = [ContourLoop {
            pts: vec![(0, 0), (0, 2), (2, 2), (2, 0)],
            hard: vec![false; 4],
            hole: false,
            flat: true,
            region: 1,
        }];
        let m = build_polymesh(&loops);
        assert_eq!(m.polys.len(), 1);
        assert_eq!(m.polys[0].len(), 4);
        let p = &m.polys[0];
        let area: i64 = (0..p.len())
            .map(|i| {
                let a = m.verts[p[i] as usize];
                let b = m.verts[p[(i + 1) % p.len()] as usize];
                a.0 as i64 * b.1 as i64 - b.0 as i64 * a.1 as i64
            })
            .sum();
        assert_eq!(area, 8, "CW вход нормализован в исходных индексах");
    }

    #[test]
    fn merge_does_not_cross_regions() {
        let verts = [(0, 0), (1, 0), (0, 1), (1, 1)];
        let (polys, adj, regions) =
            merge_polys(vec![vec![0, 1, 2], vec![1, 3, 2]], vec![1, 2], &verts);
        assert_eq!(polys.len(), 2, "регионы нельзя объединять");
        assert_eq!(regions, vec![1, 2]);
        assert_eq!(adj[0][1], 1, "портал между регионами сохранён");
        assert_eq!(adj[1][2], 0);
    }
}
