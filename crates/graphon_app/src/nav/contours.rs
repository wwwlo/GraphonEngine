//! Трассировка контуров регионов (этап B, шаг 3).
//!
//! Wall-following по периметру: каждая проходимая ячейка региона даёт
//! направленные рёбра на сторонах, выходящих в «чужое» (непроходимо,
//! другой регион, край сетки). Направление — с интерьером слева: внешние
//! петли обходятся CCW (площадь > 0), дырки — CW (площадь < 0). У угла с
//! двумя исходящими рёбрами (диагональное самокасание региона) берётся
//! ребро той же ячейки, что и входящее — петля-восьмёрка затем режется
//! по повторным вершинам на простые петли.
//!
//! Упрощение — Ramer–Douglas–Peucker с порогом `simplify_eps` (в ячейках):
//! внутренние точки прямых стен схлопываются. RDP сохраняет hard-вершины
//! порталов; последующий точный проход удаляет их коллинеарные середины
//! только на плоских участках и без смены соседнего региона.

use std::collections::HashMap;

use super::regions::Regions;

/// Петля контура региона: углы сетки (координаты углов 0..=width/depth).
#[derive(Clone, Debug)]
pub struct ContourLoop {
    /// Вершины петли (без замыкающего дубля). CCW — внешняя, CW — дырка.
    pub pts: Vec<(i32, i32)>,
    /// hard[i] — вершина на границе с другим проходимым регионом (портал).
    pub hard: Vec<bool>,
    /// Дырка (обход по часовой, shoelace-площадь < 0).
    pub hole: bool,
    /// Все окрестности вершин плоские: безопасна оптимизация без detail mesh.
    pub flat: bool,
    /// Идентификатор региона.
    pub region: u32,
}

/// Направленное граничное ребро: от угла `from` к углу `to`, принадлежит
/// ячейке `cell` (для разрешения диагональных самокасаний).
#[derive(Clone, Copy, Debug)]
struct Edge {
    from: (i32, i32),
    to: (i32, i32),
    cell: usize,
}

/// Трассировка + упрощение контуров всех регионов. `simplify_eps` — в
/// ячейках (конфиг `simplify_error`).
pub fn trace_contours(
    regions: &Regions,
    walk: &[bool],
    width: usize,
    depth: usize,
    simplify_eps: f32,
) -> Vec<ContourLoop> {
    trace_contours_with_floors(regions, walk, width, depth, simplify_eps, None)
}

/// Вариант для запекания: без detail mesh нельзя выбрасывать единственные
/// образцы высоты на наклонных границах, поэтому там коллинеарные hard-точки
/// сохраняются. На плоских участках упрощение полное.
pub fn trace_contours_with_floors(
    regions: &Regions,
    walk: &[bool],
    width: usize,
    depth: usize,
    simplify_eps: f32,
    floors: Option<&[Option<f32>]>,
) -> Vec<ContourLoop> {
    // Граничные рёбра по регионам — за один проход по ячейкам.
    let mut by_region: Vec<Vec<Edge>> = vec![Vec::new(); regions.count as usize + 1];
    for z in 0..depth as i64 {
        for x in 0..width as i64 {
            let c = z as usize * width + x as usize;
            let r = regions.id[c];
            if r == 0 {
                continue;
            }
            let exposed = |dx: i64, dz: i64| -> bool {
                let (nx, nz) = (x + dx, z + dz);
                if nx < 0 || nz < 0 || nx >= width as i64 || nz >= depth as i64 {
                    return true;
                }
                let nb = nz as usize * width + nx as usize;
                !walk[nb] || regions.id[nb] != r
            };
            let (x, z) = (x as i32, z as i32);
            // Интерьер слева: N-сторона → восток, E → юг, S → запад, W → север.
            if exposed(0, -1) {
                by_region[r as usize].push(Edge {
                    from: (x, z),
                    to: (x + 1, z),
                    cell: c,
                });
            }
            if exposed(1, 0) {
                by_region[r as usize].push(Edge {
                    from: (x + 1, z),
                    to: (x + 1, z + 1),
                    cell: c,
                });
            }
            if exposed(0, 1) {
                by_region[r as usize].push(Edge {
                    from: (x + 1, z + 1),
                    to: (x, z + 1),
                    cell: c,
                });
            }
            if exposed(-1, 0) {
                by_region[r as usize].push(Edge {
                    from: (x, z + 1),
                    to: (x, z),
                    cell: c,
                });
            }
        }
    }

    let mut out = Vec::new();
    for r in 1..=regions.count as usize {
        for raw in trace_region(&by_region[r]) {
            let mut pts = raw;
            // Удалить подряд идущие дубликаты (защита).
            pts.dedup_by(|a, b| a == b);
            if pts.len() < 3 {
                continue;
            }
            let mut hard = hard_vertices(&pts, regions, walk, width, depth, r as u32);
            let simplified = simplify_closed(&pts, &hard, simplify_eps);
            let foreign = foreign_regions(&simplified, regions, walk, width, depth, r as u32);
            let flat = flat_vertices(&simplified, floors, width, depth);
            let pts = simplify_collinear(&simplified, &foreign, &flat);
            hard = hard_vertices(&pts, regions, walk, width, depth, r as u32);
            let hole = signed_area(&pts) < 0.0;
            let flat = flat_vertices(&pts, floors, width, depth)
                .into_iter()
                .all(|flat| flat);
            out.push(ContourLoop {
                pts,
                hard,
                hole,
                flat,
                region: r as u32,
            });
        }
    }
    out
}

/// Обход рёбер региона в петли. При повторной встрече стартового угла
/// (восьмёрка) — разрез на простые петли.
fn trace_region(edges: &[Edge]) -> Vec<Vec<(i32, i32)>> {
    let mut outgoing: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
    for (i, e) in edges.iter().enumerate() {
        outgoing.entry(e.from).or_default().push(i);
    }
    let mut used = vec![false; edges.len()];
    let mut loops = Vec::new();
    for start in 0..edges.len() {
        if used[start] {
            continue;
        }
        let mut loop_pts = vec![edges[start].from, edges[start].to];
        used[start] = true;
        let mut cur = start;
        loop {
            let corner = edges[cur].to;
            let next = match outgoing.get(&corner) {
                Some(cands) => {
                    // Приоритет — ребру той же ячейки (диагональное
                    // самокасание); иначе единственному; иначе минимуму.
                    cands
                        .iter()
                        .find(|&&ci| !used[ci] && edges[ci].cell == edges[cur].cell)
                        .or_else(|| cands.iter().find(|&&ci| !used[ci]))
                        .or_else(|| cands.iter().find(|&&ci| used[ci] && ci == start))
                        .copied()
                }
                None => None,
            };
            match next {
                Some(ci) if used[ci] && ci == start => break,
                Some(ci) => {
                    used[ci] = true;
                    cur = ci;
                    loop_pts.push(edges[cur].to);
                }
                None => break, // разрыв (не должен случаться) — петля как есть
            }
            if loop_pts.len() > edges.len() + 1 {
                break; // защита от цикла
            }
        }
        // Замыкающий дубль убрать (стартовый угол повторится при разрезе).
        if loop_pts.len() > 1 && loop_pts.first() == loop_pts.last() {
            loop_pts.pop();
        }
        loops.extend(split_at_repeats(loop_pts));
    }
    loops
}

/// Разрез петли по повторным вершинам (защита от восьмёрок) на простые
/// петли: первая повторная вершина даёт две дуги, каждая рекурсивно
/// разрезается дальше.
fn split_at_repeats(pts: Vec<(i32, i32)>) -> Vec<Vec<(i32, i32)>> {
    let mut seen: HashMap<(i32, i32), usize> = HashMap::new();
    let mut rep: Option<(usize, usize)> = None;
    for (i, &p) in pts.iter().enumerate() {
        if let Some(&first) = seen.get(&p) {
            rep = Some((first, i));
            break;
        }
        seen.insert(p, i);
    }
    let Some((a, b)) = rep else {
        return vec![pts];
    };
    let mut out = Vec::new();
    let mut arc1: Vec<(i32, i32)> = pts[a..=b].to_vec();
    let mut arc2: Vec<(i32, i32)> = pts[b..].to_vec();
    arc2.extend_from_slice(&pts[..=a]);
    for mut arc in [arc1.split_off(0), arc2] {
        // Дуга замкнута в вершине разреза (arc[0] == arc[last]).
        arc.pop();
        if arc.len() >= 3 {
            out.extend(split_at_repeats(arc));
        }
    }
    out
}

/// Hard-вершины: угол, к которому примыкает чужая проходимая ячейка
/// (другой живой регион) — будущий портал, RDP не трогает.
fn hard_vertices(
    pts: &[(i32, i32)],
    regions: &Regions,
    walk: &[bool],
    width: usize,
    depth: usize,
    region: u32,
) -> Vec<bool> {
    foreign_regions(pts, regions, walk, width, depth, region)
        .iter()
        .map(|ids| !ids.is_empty())
        .collect()
}

/// Соседние проходимые регионы у каждого угла. Порядок канонический, чтобы
/// одинаковые участки портала одинаково упрощались с обеих сторон.
fn foreign_regions(
    pts: &[(i32, i32)],
    regions: &Regions,
    walk: &[bool],
    width: usize,
    depth: usize,
    region: u32,
) -> Vec<Vec<u32>> {
    let mut out = vec![Vec::new(); pts.len()];
    for (i, &(cx, cz)) in pts.iter().enumerate() {
        for dz in -1..=0i64 {
            for dx in -1..=0i64 {
                let (x, z) = (cx as i64 + dx, cz as i64 + dz);
                if x < 0 || z < 0 || x >= width as i64 || z >= depth as i64 {
                    continue;
                }
                let c = z as usize * width + x as usize;
                let id = regions.id[c];
                if walk[c] && id != 0 && id != region && !out[i].contains(&id) {
                    out[i].push(id);
                }
            }
        }
        out[i].sort_unstable();
    }
    out
}

/// Плоская ли окрестность угла. Без высот (unit-тесты контуров) геометрия
/// считается плоской. На перепаде высот точка становится образцом detail.
fn flat_vertices(
    pts: &[(i32, i32)],
    floors: Option<&[Option<f32>]>,
    width: usize,
    depth: usize,
) -> Vec<bool> {
    let Some(floors) = floors else {
        return vec![true; pts.len()];
    };
    pts.iter()
        .map(|&(cx, cz)| {
            let mut level: Option<f32> = None;
            for dz in -1..=0i64 {
                for dx in -1..=0i64 {
                    let (x, z) = (cx as i64 + dx, cz as i64 + dz);
                    if x < 0 || z < 0 || x >= width as i64 || z >= depth as i64 {
                        continue;
                    }
                    let Some(h) = floors[z as usize * width + x as usize] else {
                        continue;
                    };
                    if level.is_some_and(|old| (old - h).abs() > 1e-4) {
                        return false;
                    }
                    level = Some(h);
                }
            }
            true
        })
        .collect()
}

/// Снять избыточные точки с прямых участков после RDP. В отличие от общего
/// RDP здесь можно удалять hard-точки, но только если набор соседних регионов
/// не меняется: концы порталов и стыки разных соседей остаются на месте.
fn simplify_collinear(pts: &[(i32, i32)], foreign: &[Vec<u32>], flat: &[bool]) -> Vec<(i32, i32)> {
    debug_assert_eq!(pts.len(), foreign.len());
    debug_assert_eq!(pts.len(), flat.len());
    let mut pts = pts.to_vec();
    let mut foreign = foreign.to_vec();
    let mut flat = flat.to_vec();
    while pts.len() > 3 {
        let mut remove = None;
        for i in 0..pts.len() {
            let prev = (i + pts.len() - 1) % pts.len();
            let next = (i + 1) % pts.len();
            if foreign[i] != foreign[prev]
                || foreign[i] != foreign[next]
                || !flat[i]
                || !flat[prev]
                || !flat[next]
            {
                continue;
            }
            let (a, b, c) = (pts[prev], pts[i], pts[next]);
            let cross = (b.0 as i64 - a.0 as i64) * (c.1 as i64 - a.1 as i64)
                - (b.1 as i64 - a.1 as i64) * (c.0 as i64 - a.0 as i64);
            let between = (b.0 as i64 - a.0 as i64) * (b.0 as i64 - c.0 as i64)
                + (b.1 as i64 - a.1 as i64) * (b.1 as i64 - c.1 as i64)
                <= 0;
            if cross == 0 && between {
                remove = Some(i);
                break;
            }
        }
        let Some(i) = remove else { break };
        pts.remove(i);
        foreign.remove(i);
        flat.remove(i);
    }
    pts
}

/// Shoelace-площадь петли (в квадратах ячеек; > 0 — CCW).
fn signed_area(pts: &[(i32, i32)]) -> f64 {
    let mut a = 0.0;
    for i in 0..pts.len() {
        let (x0, z0) = pts[i];
        let (x1, z1) = pts[(i + 1) % pts.len()];
        a += x0 as f64 * z1 as f64 - x1 as f64 * z0 as f64;
    }
    a * 0.5
}

/// Точка → отрезок (в ячейках).
fn seg_dist(p: (i32, i32), a: (i32, i32), b: (i32, i32)) -> f32 {
    let (px, pz) = (p.0 as f64, p.1 as f64);
    let (ax, az) = (a.0 as f64, a.1 as f64);
    let (bx, bz) = (b.0 as f64, b.1 as f64);
    let (dx, dz) = (bx - ax, bz - az);
    let len2 = dx * dx + dz * dz;
    let t = if len2 < 1e-12 {
        0.0
    } else {
        (((px - ax) * dx + (pz - az) * dz) / len2).clamp(0.0, 1.0)
    };
    let (qx, qz) = (ax + t * dx, az + t * dz);
    ((px - qx).powi(2) + (pz - qz).powi(2)).sqrt() as f32
}

/// RDP замкнутой петли: защищённые (hard) вершины и стартовый якорь
/// разбивают петлю на пролёты, внутри каждого — классический RDP с
/// порогом `eps`. Результат нормализован: начинается с исходной вершины 0.
pub fn simplify_closed(pts: &[(i32, i32)], hard: &[bool], eps: f32) -> Vec<(i32, i32)> {
    debug_assert_eq!(pts.len(), hard.len());
    let n = pts.len();
    if n < 4 {
        return pts.to_vec();
    }
    // Опорные точки: hard + якорь напротив старта (самая удалённая от
    // вершины 0 — гарантированный угол, а не случайный шов трассировки).
    let mut keep: Vec<usize> = vec![0];
    for i in 1..n {
        if hard[i] {
            keep.push(i);
        }
    }
    if keep.len() == 1 {
        let far = (1..n)
            .max_by_key(|&i| {
                let dx = pts[i].0 as i64 - pts[0].0 as i64;
                let dz = pts[i].1 as i64 - pts[0].1 as i64;
                dx * dx + dz * dz
            })
            .unwrap();
        keep.push(far);
    }
    let mut out: Vec<(i32, i32)> = Vec::new();
    for w in 0..keep.len() {
        let a = keep[w];
        let b = keep[(w + 1) % keep.len()];
        let (a, b) = if b > a { (a, b) } else { (a, b + n) };
        // Пролёт (a..b) по кольцу; промежуточные — RDP, конец — якорь.
        rdp_span(pts, a, b, eps, &mut out);
        out.push(pts[b % n]);
    }
    // Последняя точка всегда исходная вершина 0 — вернуть в начало.
    if out.len() > 1 && out.last() == Some(&pts[0]) {
        let first = out.pop().unwrap();
        out.insert(0, first);
    }
    out.dedup_by(|x, y| x == y);
    out
}

/// RDP на пролёте кольца от a до b (b — индекс по развёртке, может ≥ n).
/// В out дописываются промежуточные точки (концы — уже у вызывающего).
fn rdp_span(pts: &[(i32, i32)], a: usize, b: usize, eps: f32, out: &mut Vec<(i32, i32)>) {
    let n = pts.len();
    let at = |i: usize| pts[i % n];
    if b <= a + 1 {
        return;
    }
    let (pa, pb) = (at(a), at(b));
    let mut worst: f32 = -1.0;
    let mut worst_i = usize::MAX;
    for i in a + 1..b {
        let d = seg_dist(at(i), pa, pb);
        if d > worst {
            worst = d;
            worst_i = i;
        }
    }
    if worst > eps && worst_i != usize::MAX {
        rdp_span(pts, a, worst_i, eps, out);
        out.push(at(worst_i));
        rdp_span(pts, worst_i, b, eps, out);
    }
}

#[cfg(test)]
mod tests {
    use super::super::regions::{build_regions, distance_field};
    use super::*;

    fn regions_of(walk: &[bool], w: usize, d: usize, min_area: u32) -> (Vec<u32>, Regions) {
        let floors: Vec<Option<f32>> = walk.iter().map(|&b| b.then_some(0.0)).collect();
        let dist = distance_field(walk, w, d);
        let r = build_regions(walk, &dist, w, d, min_area, &floors, 0.4);
        let ids = r.id.clone();
        (ids, r)
    }

    #[test]
    fn rdp_known_polyline() {
        // Ломаная с двумя едва заметными изломами; eps=0.5 схлопывает всё.
        let pts = [(0, 0), (1, 0), (2, 0), (3, 0), (4, 0)];
        let hard = [false; 5];
        let s = simplify_closed(&pts, &hard, 0.5);
        assert_eq!(s.len(), 2, "почти прямая — два якоря: {s:?}");
        // Явный излом (0,0)-(2,0)-(2,2): угол на (2,0) сохраняется.
        let pts = [(0, 0), (2, 0), (2, 2), (0, 2)];
        let hard = [false; 4];
        let s = simplify_closed(&pts, &hard, 0.5);
        assert_eq!(s.len(), 4, "прямоугольник — 4 угла: {s:?}");
    }

    #[test]
    fn rect_region_four_corners() {
        // Один регион 10×10 в стенах — контур после RDP: ровно 4 угла.
        let mut walk = vec![false; 14 * 14];
        for z in 2..12 {
            for x in 2..12 {
                walk[z * 14 + x] = true;
            }
        }
        let (_, r) = regions_of(&walk, 14, 14, 1);
        let loops = trace_contours(&r, &walk, 14, 14, 1.3);
        assert_eq!(loops.len(), 1, "один регион — одна внешняя петля");
        let l = &loops[0];
        assert!(!l.hole);
        assert_eq!(l.pts.len(), 4, "прямоугольник → 4 вершины: {:?}", l.pts);
        assert_eq!(l.pts, vec![(2, 2), (12, 2), (12, 12), (2, 12)]);
    }

    #[test]
    fn hard_vertices_kept_on_portal() {
        // Две раздельные комнаты с дверью (16×16): бассейны сходятся в
        // проёме — углы проёма на контурах обеих комнат hard (порталы).
        let mut walk = vec![false; 16 * 16];
        for z in 1..15 {
            for x in 1..15 {
                if (7..=8).contains(&x) && !(7..=8).contains(&z) {
                    continue;
                }
                walk[z * 16 + x] = true;
            }
        }
        let (_, r) = regions_of(&walk, 16, 16, 1);
        assert_eq!(r.count, 2, "два бассейна: {}", r.count);
        let loops = trace_contours(&r, &walk, 16, 16, 1.3);
        assert_eq!(loops.len(), 2, "по внешнему контуру на комнату");
        for l in &loops {
            let hard_n = l.hard.iter().filter(|&&h| h).count();
            assert!(hard_n >= 2, "порталы двери hard: {:?}", l.pts);
        }
    }

    #[test]
    fn collinear_hard_middle_removed_portal_ends_stay() {
        let pts = vec![(0, 0), (1, 0), (2, 0), (3, 0), (3, 2), (0, 2)];
        let foreign = vec![vec![], vec![1], vec![1], vec![1], vec![], vec![]];
        let flat = vec![true; pts.len()];
        let area = signed_area(&pts);
        let out = simplify_collinear(&pts, &foreign, &flat);
        assert!(!out.contains(&(2, 0)), "середина прямого портала удалена");
        assert!(out.contains(&(1, 0)) && out.contains(&(3, 0)));
        assert_eq!(signed_area(&out), area, "форма и площадь не изменились");

        let mut sloped = flat;
        sloped[2] = false;
        let out = simplify_collinear(&pts, &foreign, &sloped);
        assert_eq!(out, pts, "образцы высоты и их соседи сохранены");
    }

    #[test]
    fn collinear_simplification_keeps_height_flags_aligned() {
        let pts = vec![(0, 0), (1, 0), (2, 0), (3, 0), (4, 0), (4, 2), (0, 2)];
        let foreign = vec![Vec::new(); pts.len()];
        let flat = vec![true, true, true, false, false, true, true];
        let out = simplify_collinear(&pts, &foreign, &flat);
        assert!(out.contains(&(3, 0)), "не-плоский образец высоты сохранён");
        assert!(out.contains(&(2, 0)) && out.contains(&(4, 0)));
        assert!(!out.contains(&(1, 0)));
    }

    #[test]
    fn ring_region_has_cw_hole() {
        // Регион-кольцо: пол 14×14, колонна 4×4 в центре — дырка CW.
        let mut walk = vec![false; 16 * 16];
        for z in 1..15 {
            for x in 1..15 {
                walk[z * 16 + x] = true;
            }
        }
        for z in 6..10 {
            for x in 6..10 {
                walk[z * 16 + x] = false;
            }
        }
        // min_area по умолчанию (20): изолированные chamfer-пики по углам
        // у колонны (1 ячейка) сливаются с основным регионом.
        let (_, r) = regions_of(&walk, 16, 16, 20);
        let loops = trace_contours(&r, &walk, 16, 16, 1.3);
        assert_eq!(loops.len(), 2, "кольцо: внешняя + дырка");
        let holes: Vec<_> = loops.iter().filter(|l| l.hole).collect();
        assert_eq!(holes.len(), 1);
        assert_eq!(holes[0].pts.len(), 4, "квадратная колонна → 4 угла");
        // Дырка CW (площадь < 0) и покрывает колонну с допуском RDP
        // (хорда может срезать угол в пределах simplify_error).
        assert!(signed_area(&holes[0].pts) < 0.0, "дырка — CW");
        let hole_area = signed_area(&holes[0].pts).abs();
        assert!(
            (hole_area - 16.0).abs() < 3.0,
            "площадь дырки {hole_area} ≈ 16"
        );
        for &(x, z) in &holes[0].pts {
            // Глубоко внутри колонны (граница — ок: RDP-скосы углов).
            let strictly_inside =
                (7..10).contains(&(x as usize)) && (7..10).contains(&(z as usize));
            assert!(!strictly_inside, "вершина глубоко в дырке: {x},{z}");
        }
    }

    #[test]
    fn diagonal_touch_splits_into_simple_loops() {
        // Две проходимые ячейки по диагонали (самокасание в углу) — после
        // слияния соседями по водоразделу такое возможно; петли должны
        // остаться простыми (без повторных вершин).
        let mut walk = vec![false; 8 * 8];
        walk[3 * 8 + 3] = true;
        walk[4 * 8 + 4] = true;
        // Минимальная площадь 1 — регион жив, несмотря на площадь 2.
        let (_, r) = regions_of(&walk, 8, 8, 1);
        let loops = trace_contours(&r, &walk, 8, 8, 1.3);
        assert!(!loops.is_empty());
        for l in &loops {
            let mut seen = std::collections::HashSet::new();
            for p in &l.pts {
                assert!(seen.insert(p), "повторная вершина в петле {:?}", l.pts);
            }
        }
    }
}
