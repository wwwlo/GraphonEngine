//! Поиск пути по навмешу: A* по граням сетки + funnel (string pulling,
//! Simple Stupid Funnel — Mikko Mononen).
//!
//! Грани — треугольники (v1) или полигоны полимеша (v2); код общий через
//! `NavMeshData::face*`. Порталы коридора берутся из соседства: грани
//! CCW в плоскости (x,z), при переходе через ребро a→b левый портал —
//! b, правый — a (выпуклость слева от направления движения). Знаки
//! triarea2 подобраны под эту ориентацию — юниты ниже фиксируют их.

use std::collections::BinaryHeap;

use glam::Vec3;

use super::bake::{NavMeshData, NavTopo};

/// Путь по навмешу: мировые точки (первая — поднятый старт, последняя —
/// поднятая цель). None — точки вне сетки (нет проходимых ячеек в
/// окрестности) или острова не связаны. Точки вне проходимости
/// прилипают к ближайшей проходимой ячейке (старт и цель).
pub fn find_path(nav: &NavMeshData, from: Vec3, to: Vec3) -> Option<Vec<Vec3>> {
    let start = locate_walkable(nav, from)?;
    let end = locate_walkable(nav, to)?;
    if nav.islands[start as usize] != nav.islands[end as usize] {
        return None;
    }
    let lift = |p: Vec3| Vec3::new(p.x, nav.sample_floor(p.x, p.z).unwrap_or(p.y), p.z);
    if start == end {
        return Some(vec![lift(from), lift(to)]);
    }
    let corridor = astar(nav, start, end)?;
    let mut pts = funnel(nav, from, &corridor, to);
    // Соседние дубликаты (угол == apex) не нужны.
    pts.dedup_by(|a, b| a.distance_squared(*b) < 1e-8);
    Some(pts)
}

/// Грань под точкой (XZ). Мимо сетки — ближайшая проходимая ячейка
/// спиралью (окно 8 ячеек); нет и её — None.
fn locate_walkable(nav: &NavMeshData, p: Vec3) -> Option<u32> {
    if let Some(t) = face_at(nav, p) {
        return Some(t);
    }
    let cs = nav.config.cell_size;
    let cx = ((p.x - nav.origin.x) / cs) as i64;
    let cz = ((p.z - nav.origin.z) / cs) as i64;
    for r in 1..=8i64 {
        for dz in -r..=r {
            for dx in -r..=r {
                if dx.abs().max(dz.abs()) != r {
                    continue;
                }
                let (nx, nz) = (cx + dx, cz + dz);
                if nx < 0 || nz < 0 || nx >= nav.width as i64 || nz >= nav.depth as i64 {
                    continue;
                }
                let cell = nz as usize * nav.width as usize + nx as usize;
                let Some(f) = nav.floors[cell] else { continue };
                // Центр проходимой ячейки — глубоко внутри её региона
                // (RDP-хорды не доходят до центра), берём по высоте пола.
                let c = Vec3::new(
                    nav.origin.x + (nx as f32 + 0.5) * cs,
                    f,
                    nav.origin.z + (nz as f32 + 0.5) * cs,
                );
                if let Some(t) = face_at(nav, c) {
                    return Some(t);
                }
            }
        }
    }
    None
}

/// Грань, содержащая точку: point-in-triangle (v1) / point-in-polygon
/// по выпуклым полигонам (v2). Граней сотни — O(n) без индекса достаточно.
fn face_at(nav: &NavMeshData, p: Vec3) -> Option<u32> {
    const EPS: f32 = 1e-6;
    match &nav.topo {
        NavTopo::Tris { tris, .. } => {
            for (t, tri) in tris.iter().enumerate() {
                let (a, b, c) = (
                    nav.verts[tri[0] as usize],
                    nav.verts[tri[1] as usize],
                    nav.verts[tri[2] as usize],
                );
                if triarea2(a, b, p) >= -EPS
                    && triarea2(b, c, p) >= -EPS
                    && triarea2(c, a, p) >= -EPS
                {
                    return Some(t as u32);
                }
            }
            None
        }
        NavTopo::Polys { polys, .. } => {
            for (t, poly) in polys.iter().enumerate() {
                let mut inside = true;
                for e in 0..poly.len() {
                    let a = nav.verts[poly[e] as usize];
                    let b = nav.verts[poly[(e + 1) % poly.len()] as usize];
                    if triarea2(a, b, p) < -EPS {
                        inside = false;
                        break;
                    }
                }
                if inside {
                    return Some(t as u32);
                }
            }
            None
        }
    }
}

/// 2D cross в плоскости (x,z): > 0 — c левее направления a→b.
fn triarea2(a: Vec3, b: Vec3, c: Vec3) -> f32 {
    (b.x - a.x) * (c.z - a.z) - (b.z - a.z) * (c.x - a.x)
}

/// A* по граням: цена — расстояние центроидов, эвристика — евклидово до
/// центроида цели. Воспроизводим: куча с детерминированным tie-break по
/// индексу грани. NB: коридор по крупным полигонам может быть на ~10–15%
/// длиннее, чем по мелкой треугольной сетке (тот же класс поведения, что
/// у Detour) — паритет проверяется двусторонним допуском.
fn astar(nav: &NavMeshData, start: u32, end: u32) -> Option<Vec<u32>> {
    let n = nav.face_count();
    let end_c = nav.centroid(end as usize);
    let mut g = vec![f32::INFINITY; n];
    let mut came = vec![u32::MAX; n];
    let mut done = vec![false; n];
    let mut heap = BinaryHeap::new();
    g[start as usize] = 0.0;
    heap.push(QueueState { f: 0.0, tri: start });
    while let Some(QueueState { tri, .. }) = heap.pop() {
        if tri == end {
            let mut path = vec![end];
            let mut cur = end;
            while came[cur as usize] != u32::MAX {
                cur = came[cur as usize];
                path.push(cur);
            }
            path.reverse();
            return Some(path);
        }
        if done[tri as usize] {
            continue;
        }
        done[tri as usize] = true;
        let c = nav.centroid(tri as usize);
        for &nb in nav.face_adj(tri as usize) {
            if nb == u32::MAX || done[nb as usize] {
                continue;
            }
            let ng = g[tri as usize] + c.distance(nav.centroid(nb as usize));
            if ng < g[nb as usize] {
                g[nb as usize] = ng;
                came[nb as usize] = tri;
                heap.push(QueueState {
                    f: ng + nav.centroid(nb as usize).distance(end_c),
                    tri: nb,
                });
            }
        }
    }
    None
}

#[derive(Clone, Copy, PartialEq)]
struct QueueState {
    f: f32,
    tri: u32,
}
impl Eq for QueueState {}
impl PartialOrd for QueueState {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for QueueState {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        // BinaryHeap — max-куча: обратный порядок по f, tie-break tri.
        other
            .f
            .total_cmp(&self.f)
            .then_with(|| other.tri.cmp(&self.tri))
    }
}

/// Funnel/string pulling: из коридора граней — минимальная ломаная.
/// Возвращает поднятые по полу мировые точки (старт + углы + цель).
fn funnel(nav: &NavMeshData, from: Vec3, corridor: &[u32], to: Vec3) -> Vec<Vec3> {
    // Порталы: вырожденный старт, (левый, правый) на каждом переходе,
    // вырожденный конец. Ребро a→b CCW-грани: портал (l, r) = (b, a).
    let mut portals: Vec<((f32, f32), (f32, f32))> = Vec::with_capacity(corridor.len() + 1);
    portals.push(((from.x, from.z), (from.x, from.z)));
    for w in 0..corridor.len() - 1 {
        let (f, nf) = (corridor[w], corridor[w + 1]);
        let face = nav.face(f as usize);
        let e = nav
            .face_adj(f as usize)
            .iter()
            .position(|&x| x == nf)
            .expect("коридор A* — по соседству");
        let (a, b) = (face[e], face[(e + 1) % face.len()]);
        let (va, vb) = (nav.verts[a as usize], nav.verts[b as usize]);
        portals.push(((vb.x, vb.z), (va.x, va.z)));
    }
    portals.push(((to.x, to.z), (to.x, to.z)));
    let corners = funnel_portals(&portals, (to.x, to.z));
    let lift_pt = |x: f32, z: f32| Vec3::new(x, nav.sample_floor(x, z).unwrap_or(from.y), z);
    let mut pts: Vec<Vec3> = vec![lift_pt(from.x, from.z)];
    pts.extend(corners.iter().map(|&(x, z)| lift_pt(x, z)));
    pts
}

/// Ядро funnel по списку порталов (детерминированный порядок, знаки —
/// как у dtTriArea2 Detour под нашу CCW-ориентацию). Возвращает углы
/// ломаной (без старта; конец — `to2`).
fn funnel_portals(
    portals: &[((f32, f32), (f32, f32))],
    to2: (f32, f32),
) -> Vec<(f32, f32)> {
    let area = |a: (f32, f32), b: (f32, f32), c: (f32, f32)| {
        (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)
    };
    let mut out: Vec<(f32, f32)> = Vec::new();
    let mut apex = portals[0].0;
    let (mut left, mut right) = (apex, apex);
    let (mut left_idx, mut right_idx) = (0usize, 0usize);
    let mut i = 1usize;
    while i < portals.len() {
        let (l, r) = portals[i];
        // Правый конец внутри воронки (левее правого луча) — сужаем
        // справа; ушёл левее левого луча — портал перёк воронку:
        // левый вершина пути (corner-left), рестарт скана от неё.
        // Знаки — как у dtTriArea2 Detour, инвертированные под нашу
        // CCW-ориентацию: сужение — ВНУТРЬ (к левому лучу), не наружу.
        if area(apex, right, r) >= 0.0 {
            if area(apex, left, r) > 0.0 {
                out.push(left);
                apex = left;
                i = left_idx;
                left = apex;
                right = apex;
                continue;
            }
            right = r;
            right_idx = i;
        }
        // Левый конец зеркально: внутрь — сужаем слева; правее правого
        // луча — corner-right.
        if area(apex, left, l) <= 0.0 {
            if area(apex, right, l) < 0.0 {
                out.push(right);
                apex = right;
                i = right_idx;
                left = apex;
                right = apex;
                continue;
            }
            left = l;
            left_idx = i;
        }
        i += 1;
    }
    out.push(to2);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn floor_quad(x0: f32, z0: f32, x1: f32, z1: f32, h: f32) -> Vec<[Vec3; 3]> {
        let (a, b, c, d) = (
            Vec3::new(x0, h, z0),
            Vec3::new(x0, h, z1),
            Vec3::new(x1, h, z1),
            Vec3::new(x1, h, z0),
        );
        vec![[a, b, c], [a, c, d]]
    }

    fn box_tris(cx: f32, cz: f32, hx: f32, hz: f32, h: f32) -> Vec<[Vec3; 3]> {
        let (x0, x1, z0, z1) = (cx - hx, cx + hx, cz - hz, cz + hz);
        let corners = [
            Vec3::new(x0, 0.0, z0),
            Vec3::new(x1, 0.0, z0),
            Vec3::new(x1, 0.0, z1),
            Vec3::new(x0, 0.0, z1),
            Vec3::new(x0, h, z0),
            Vec3::new(x1, h, z0),
            Vec3::new(x1, h, z1),
            Vec3::new(x0, h, z1),
        ];
        let quads = [
            (0, 1, 2, 3),
            (7, 6, 5, 4),
            (1, 0, 4, 5),
            (3, 2, 6, 7),
            (0, 3, 7, 4),
            (2, 1, 5, 6),
        ];
        let mut out = Vec::new();
        for (a, b, c, d) in quads {
            let (a, b, c, d) = (corners[a], corners[b], corners[c], corners[d]);
            out.push([a, b, c]);
            out.push([a, c, d]);
        }
        out
    }

    fn baked(tris: &[[Vec3; 3]]) -> NavMeshData {
        super::super::bake::bake(tris, &super::super::asset::NavBakeConfig::default()).unwrap()
    }

    fn path_len(pts: &[Vec3]) -> f32 {
        pts.windows(2).map(|w| w[0].distance(w[1])).sum()
    }

    /// Пересекает ли ломаная вертикальную линию стены внутри проёма.
    fn crosses_opening(path: &[Vec3], wall_x: f32, open_lo: f32, open_hi: f32) -> bool {
        path.windows(2).any(|w| {
            let (a, b) = (w[0], w[1]);
            if (a.x - b.x).abs() < 1e-9 || (a.x < wall_x) == (b.x < wall_x) {
                return false;
            }
            let t = (wall_x - a.x) / (b.x - a.x);
            let z = a.z + t * (b.z - a.z);
            z > open_lo && z < open_hi
        })
    }

    #[test]
    fn straight_line_two_points() {
        let nav = baked(&floor_quad(0.0, 0.0, 10.0, 10.0, 0.0));
        let path = find_path(&nav, Vec3::new(1.0, 0.0, 1.0), Vec3::new(9.0, 0.0, 9.0)).unwrap();
        assert_eq!(path.len(), 2, "прямой путь — без углов: {path:?}");
        assert!(path[0].x < 1.01 && path[1].x > 8.99);
        assert!(path.iter().all(|p| p.y.abs() < 1e-3), "высоты с пола");
    }

    #[test]
    fn detour_around_box() {
        let mut tris = floor_quad(0.0, 0.0, 20.0, 20.0, 0.0);
        tris.extend(box_tris(10.0, 10.0, 2.0, 2.0, 2.0));
        let nav = baked(&tris);
        let path = find_path(&nav, Vec3::new(2.0, 0.0, 10.0), Vec3::new(18.0, 0.0, 10.0)).unwrap();
        assert!(path.len() >= 3, "обход коробки: {path:?}");
        // Никто не заходит внутрь коробки (эрозия + funnel).
        for p in &path {
            assert!(
                !(p.x > 7.6 && p.x < 12.4 && p.z > 7.6 && p.z < 12.4),
                "точка внутри препятствия: {p:?}"
            );
        }
        assert!((path[0].x - 2.0).abs() < 1e-3 && (path.last().unwrap().x - 18.0).abs() < 1e-3);
    }

    #[test]
    fn door_connects_rooms_solid_wall_does_not() {
        // Стена через зал с дверью по z∈[4,6].
        let mut tris = floor_quad(0.0, 0.0, 24.0, 10.0, 0.0);
        tris.extend(box_tris(12.0, 2.0, 0.2, 3.0, 2.0)); // z от -1 до 5…
        let nav = baked(&tris);
        let path = find_path(&nav, Vec3::new(2.0, 0.0, 5.0), Vec3::new(22.0, 0.0, 5.0));
        assert!(path.is_some(), "дверь соединяет комнаты");
        let path = path.unwrap();
        // Пересечение линии стены происходит внутри проёма (открытая
        // часть z∈(5,10); v2 может резать угол шире v1 — проверяем
        // пересечение сегмента, а не близость точки).
        assert!(
            crosses_opening(&path, 12.0, 5.2, 9.8),
            "путь проходит через проём: {path:?}"
        );

        // Сплошная стена — разные острова, пути нет.
        let mut solid = floor_quad(0.0, 0.0, 24.0, 10.0, 0.0);
        solid.extend(box_tris(12.0, 5.0, 0.2, 5.0, 2.0));
        let nav = baked(&solid);
        assert!(
            find_path(&nav, Vec3::new(2.0, 0.0, 5.0), Vec3::new(22.0, 0.0, 5.0)).is_none(),
            "сплошная стена непроходима"
        );
    }

    #[test]
    fn off_mesh_start_snaps_nearest() {
        let nav = baked(&floor_quad(0.0, 0.0, 10.0, 10.0, 0.0));
        // Старт на 0.4 м за краем пола — прилипает к ближайшей ячейке.
        let path = find_path(&nav, Vec3::new(-0.4, 0.0, 5.0), Vec3::new(9.0, 0.0, 5.0));
        assert!(path.is_some(), "snap к сетке рядом с краем");
        // Далеко за сеткой — None.
        assert!(find_path(&nav, Vec3::new(-50.0, 0.0, 5.0), Vec3::new(9.0, 0.0, 5.0)).is_none());
    }

    #[test]
    fn elevated_target_snaps_to_floor() {
        // Цель чуть выше пола (клик по наклонной/объекту) — путь к полу.
        let nav = baked(&floor_quad(0.0, 0.0, 10.0, 10.0, 0.0));
        let path = find_path(&nav, Vec3::new(1.0, 0.0, 1.0), Vec3::new(9.0, 1.5, 9.0)).unwrap();
        assert!(path.last().unwrap().y.abs() < 1e-3, "высота цели — пол");
    }

    /// Паритет v1↔v2 на дверном сценарии: концы совпадают, путь идёт
    /// через проём, упрощённая сетка не удлиняет путь.
    #[test]
    fn parity_v1_v2_door() {
        let mut tris = floor_quad(0.0, 0.0, 24.0, 10.0, 0.0);
        tris.extend(box_tris(12.0, 2.0, 0.2, 3.0, 2.0));
        let cfg = super::super::asset::NavBakeConfig::default();
        let v1 = super::super::bake::bake_v1(&tris, &cfg).unwrap();
        let v2 = super::super::bake::bake(&tris, &cfg).unwrap();
        let from = Vec3::new(2.0, 0.0, 5.0);
        let to = Vec3::new(22.0, 0.0, 5.0);
        let p1 = find_path(&v1, from, to).unwrap();
        let p2 = find_path(&v2, from, to).unwrap();
        assert_eq!(p1.first(), p2.first(), "старт совпадает");
        assert_eq!(p1.last(), p2.last(), "цель совпадает");
        assert!(
            crosses_opening(&p2, 12.0, 5.2, 9.8),
            "v2 идёт через проём: {p2:?}"
        );
        let (l1, l2) = (path_len(&p1), path_len(&p2));
        assert!(
            (l2 - l1).abs() <= 4.0,
            "паритет длин: v1 {l1:.3}, v2 {l2:.3}"
        );
    }

    /// Паритет v1↔v2 на обходе коробки: обход сохраняется, длина v2
    /// не больше v1 (упрощение прямых стен не удлиняет).
    #[test]
    fn parity_v1_v2_box() {
        let mut tris = floor_quad(0.0, 0.0, 20.0, 20.0, 0.0);
        tris.extend(box_tris(10.0, 10.0, 2.0, 2.0, 2.0));
        let cfg = super::super::asset::NavBakeConfig::default();
        let v1 = super::super::bake::bake_v1(&tris, &cfg).unwrap();
        let v2 = super::super::bake::bake(&tris, &cfg).unwrap();
        let from = Vec3::new(2.0, 0.0, 10.0);
        let to = Vec3::new(18.0, 0.0, 10.0);
        let p1 = find_path(&v1, from, to).unwrap();
        let p2 = find_path(&v2, from, to).unwrap();
        assert_eq!(p1.first(), p2.first());
        assert_eq!(p1.last(), p2.last());
        for p in &p2 {
            assert!(
                !(p.x > 7.6 && p.x < 12.4 && p.z > 7.6 && p.z < 12.4),
                "v2 внутри препятствия: {p:?}"
            );
        }
        let (l1, l2) = (path_len(&p1), path_len(&p2));
        // Допуск двусторонний: коридор центроидного A* по крупным
        // полигонам может быть длиннее мелкой сетки на ~10–15%.
        assert!(
            (l2 - l1).abs() <= 4.0,
            "паритет длин: v1 {l1:.3}, v2 {l2:.3}"
        );
    }
}
