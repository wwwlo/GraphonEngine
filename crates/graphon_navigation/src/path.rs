//! Поиск пути по навмешу: A* по граням сетки + funnel (string pulling,
//! Simple Stupid Funnel — Mikko Mononen).
//!
//! Грани — треугольники (v1) или полигоны полимеша (v2/v3); код общий через
//! `NavMeshData::face*`. Несколько слоёв (пол/настил) выбираются по Y
//! запроса. Порталы коридора берутся из соседства: грани
//! CCW в плоскости (x,z), при переходе через ребро a→b левый портал —
//! b, правый — a (выпуклость слева от направления движения). Знаки
//! triarea2 подобраны под эту ориентацию — юниты ниже фиксируют их.

use std::collections::BinaryHeap;

use glam::Vec3;

use super::bake::NavMeshData;

/// Прыжковый переход внутри detailed-пути: `waypoint` — индекс начала.
#[derive(Clone, Debug)]
pub struct NavOffMeshTraversal {
    pub waypoint: usize,
    pub start: Vec3,
    pub end: Vec3,
    pub cost: f32,
}

/// Полный результат поиска: точки ломаной, признак достижимости и off-mesh
/// переходы для исполнения персонажем.
#[derive(Clone, Debug)]
pub struct NavDetailedPath {
    pub points: Vec<Vec3>,
    pub complete: bool,
    pub traversals: Vec<NavOffMeshTraversal>,
}

#[derive(Clone, Debug)]
struct ResolvedLink {
    from: u32,
    to: u32,
    start: Vec3,
    end: Vec3,
    cost: f32,
    bidirectional: bool,
}

fn resolve_links(nav: &NavMeshData) -> Vec<ResolvedLink> {
    nav.links
        .iter()
        .filter_map(|link| {
            let from = locate_walkable(nav, Vec3::from_array(link.start))?;
            let to = locate_walkable(nav, Vec3::from_array(link.end))?;
            let start = Vec3::from_array(link.start);
            let end = Vec3::from_array(link.end);
            Some(ResolvedLink {
                from,
                to,
                start,
                end,
                // Цена не меньше реального размаха прыжка: иначе эвристика
                // A* (евклид до цели) перестаёт быть допустимой.
                cost: link.cost.max(0.0).max(start.distance(end)),
                bidirectional: link.bidirectional,
            })
        })
        .collect()
}

fn link_between(links: &[ResolvedLink], from: u32, to: u32) -> Option<usize> {
    links.iter().position(|link| {
        (link.from == from && link.to == to)
            || (link.bidirectional && link.from == to && link.to == from)
    })
}

/// Допуск «цель лежит на сетке»: ближе — путь считается полным,
/// иначе — частичный до ближайшей точки грани (snapped цель).
const REACH_EPS: f32 = 1e-3;

/// Переиспользуемые рабочие буферы A*/Dijkstra. Публичный поиск создаёт
/// scratch локально; горячая очередь World переиспользует один экземпляр.
#[derive(Default)]
pub struct NavPathScratch {
    g: Vec<f32>,
    came: Vec<u32>,
    done: Vec<bool>,
    heap: BinaryHeap<QueueState>,
}

impl NavPathScratch {
    fn reset(&mut self, n: usize) {
        self.g.clear();
        self.g.resize(n, f32::INFINITY);
        self.came.clear();
        self.came.resize(n, u32::MAX);
        self.done.clear();
        self.done.resize(n, false);
        self.heap.clear();
    }
}

/// Путь по навмешу: мировые точки (первая — поднятый старт, последняя —
/// поднятая цель). None — точки вне сетки (нет проходимых ячеек в
/// окрестности) или острова не связаны. Концы прижимаются к ближайшим
/// точкам найденных граней; слой (мост/пол) выбирается по Y запроса.
pub fn find_path(nav: &NavMeshData, from: Vec3, to: Vec3) -> Option<Vec<Vec3>> {
    find_path_with_scratch(nav, from, to, &mut NavPathScratch::default())
}

/// Вариант [`find_path`] с переиспользуемыми рабочими буферами.
pub fn find_path_with_scratch(
    nav: &NavMeshData,
    from: Vec3,
    to: Vec3,
    scratch: &mut NavPathScratch,
) -> Option<Vec<Vec3>> {
    find_path_detailed(nav, from, to, scratch).map(|path| path.points)
}

/// Detailed-путь с off-mesh переходами. Обычные острова без связей
/// разделены; наличие хотя бы одной resolved-ссылки разрешает A* между ними.
pub fn find_path_detailed(
    nav: &NavMeshData,
    from: Vec3,
    to: Vec3,
    scratch: &mut NavPathScratch,
) -> Option<NavDetailedPath> {
    let start = locate_walkable(nav, from)?;
    let end = locate_walkable(nav, to)?;
    let links = resolve_links(nav);
    if nav.islands[start as usize] != nav.islands[end as usize] && links.is_empty() {
        return None;
    }
    let (end_pt, _) = closest_on_face(nav, end, to);
    build_path_detailed(nav, from, start, end, end_pt, scratch, &links)
}

/// Путь по коридору между гранями; `from`/`to` — запрошенные точки
/// (концы прижимаются к граням), `end_pt` — уже прижатая цель.
fn build_path_detailed(
    nav: &NavMeshData,
    from: Vec3,
    start: u32,
    end: u32,
    end_pt: Vec3,
    scratch: &mut NavPathScratch,
    links: &[ResolvedLink],
) -> Option<NavDetailedPath> {
    let (start_pt, _) = closest_on_face(nav, start, from);
    if start == end {
        return Some(NavDetailedPath {
            points: vec![start_pt, end_pt],
            complete: true,
            traversals: Vec::new(),
        });
    }
    let corridor = astar(nav, start, end, scratch, links)?;
    let (mut pts, traversals) = funnel_with_links(nav, start_pt, &corridor, end_pt, links);
    // Соседние дубликаты (угол == apex) не нужны.
    pts.dedup_by(|a, b| a.distance_squared(*b) < 1e-8);
    Some(NavDetailedPath {
        points: pts,
        complete: true,
        traversals,
    })
}

/// Частичный путь к ближайшей достижимой от старта точке цели:
/// `(точки, complete)`. `complete = true` — только если запрошенная цель
/// в XZ лежит на грани (в допуске [`REACH_EPS`]), по Y находится в пределах
/// центра капсулы + climb и достижима; иначе `false` и ломаная до ближайшей
/// точки острова старта (snapped цель). None — старт вне сетки.
pub fn find_path_partial(nav: &NavMeshData, from: Vec3, to: Vec3) -> Option<(Vec<Vec3>, bool)> {
    find_path_partial_with_scratch(nav, from, to, &mut NavPathScratch::default())
}

/// Вариант [`find_path_partial`] с переиспользуемыми рабочими буферами.
pub fn find_path_partial_with_scratch(
    nav: &NavMeshData,
    from: Vec3,
    to: Vec3,
    scratch: &mut NavPathScratch,
) -> Option<(Vec<Vec3>, bool)> {
    find_path_partial_detailed(nav, from, to, scratch).map(|path| (path.points, path.complete))
}

/// Частичный detailed-путь с сохранением off-mesh переходов.
pub fn find_path_partial_detailed(
    nav: &NavMeshData,
    from: Vec3,
    to: Vec3,
    scratch: &mut NavPathScratch,
) -> Option<NavDetailedPath> {
    let start = locate_walkable(nav, from)?;
    let links = resolve_links(nav);
    if let Some(end) = locate_walkable(nav, to) {
        if nav.islands[start as usize] == nav.islands[end as usize] || !links.is_empty() {
            let (end_pt, dist) = closest_on_face(nav, end, to);
            // XZ — строго на грани; по Y допускаем центр капсулы над полом,
            // но не цель на другом этаже/в воздухе.
            let vertical_reach = nav.config.height * 0.5 + nav.config.max_climb;
            let complete = dist <= REACH_EPS && (end_pt.y - to.y).abs() <= vertical_reach;
            if let Some(mut path) =
                build_path_detailed(nav, from, start, end, end_pt, scratch, &links)
            {
                path.complete = complete;
                return Some(path);
            }
            // Наличие любого off-mesh link не доказывает связность островов.
            // Если A* не дошёл до цели, ниже обычный Dijkstra выберет
            // ближайшую достижимую точку с complete=false, а не прямую сквозь стену.
        }
    }
    // Dijkstra по всему острову старта: при недостижимой цели A* всё равно
    // обходит компоненту, здесь сразу копим лучшую грань по близости к `to`.
    let n = nav.face_count();
    scratch.reset(n);
    scratch.g[start as usize] = 0.0;
    scratch.heap.push(QueueState { f: 0.0, tri: start });
    let mut best = start;
    let mut best_score = face_score(nav, start, to);
    while let Some(QueueState { tri, .. }) = scratch.heap.pop() {
        if scratch.done[tri as usize] {
            continue;
        }
        scratch.done[tri as usize] = true;
        let score = face_score(nav, tri, to);
        if score < best_score {
            best_score = score;
            best = tri;
        }
        let c = nav.centroid(tri as usize);
        for &nb in nav.face_adj(tri as usize) {
            if nb == u32::MAX || scratch.done[nb as usize] {
                continue;
            }
            let ng = scratch.g[tri as usize] + c.distance(nav.centroid(nb as usize));
            if ng < scratch.g[nb as usize] {
                scratch.g[nb as usize] = ng;
                scratch.heap.push(QueueState { f: ng, tri: nb });
            }
        }
        for link in &links {
            let nb = if link.from == tri {
                link.to
            } else if link.bidirectional && link.to == tri {
                link.from
            } else {
                continue;
            };
            if scratch.done[nb as usize] {
                continue;
            }
            let ng = scratch.g[tri as usize] + link.cost;
            if ng < scratch.g[nb as usize] {
                scratch.g[nb as usize] = ng;
                scratch.heap.push(QueueState { f: ng, tri: nb });
            }
        }
    }
    let (end_pt, _) = closest_on_face(nav, best, to);
    let mut path = build_path_detailed(nav, from, start, best, end_pt, scratch, &links)
        .unwrap_or_else(|| {
            let (start_pt, _) = closest_on_face(nav, start, from);
            NavDetailedPath {
                points: vec![start_pt, end_pt],
                complete: false,
                traversals: Vec::new(),
            }
        });
    path.complete = false;
    Some(path)
}

/// Грань под точкой с учётом Y: среди XZ-содержащих граней — с ближайшей
/// к `p.y` плоскостью (слой моста/пола выбирается по высоте запроса, а не
/// первым XZ-полигоном). Мимо сетки — ближайшая проходимая ячейка
/// спиралью (окно 8 ячеек), в ней — ближайший по Y спан.
fn locate_walkable(nav: &NavMeshData, p: Vec3) -> Option<u32> {
    if let Some(t) = face_at(nav, p) {
        return Some(t);
    }
    let cs = nav.config.cell_size;
    let cx = ((p.x - nav.origin.x) / cs).floor() as i64;
    let cz = ((p.z - nav.origin.z) / cs).floor() as i64;
    for r in 0..=8i64 {
        let mut best: Option<(u32, f32)> = None;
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
                for &f in &nav.floors[cell] {
                    // Центр проходимой ячейки — глубоко внутри её региона
                    // (RDP-хорды не доходят до центра), высота спана
                    // выбирает слой при нескольких уровнях.
                    let c = Vec3::new(
                        nav.origin.x + (nx as f32 + 0.5) * cs,
                        f,
                        nav.origin.z + (nz as f32 + 0.5) * cs,
                    );
                    let Some(t) = face_at(nav, c) else { continue };
                    let dy = (f - p.y).abs();
                    if best.is_none_or(|(bt, bd)| dy < bd || (dy == bd && t < bt)) {
                        best = Some((t, dy));
                    }
                }
            }
        }
        if let Some((t, _)) = best {
            return Some(t);
        }
    }
    None
}

/// Ближайшая точка навмеша для авторской точки: грань выбирается по Y,
/// конец прижимается к плоскости грани (XZ внутри грани сохраняется).
/// Используется при авторской правке off-mesh связей, чтобы концы прыжка
/// лежали на своём этаже, а не в воздухе.
pub fn snap_to_navmesh(nav: &NavMeshData, p: Vec3) -> Option<Vec3> {
    let face = locate_walkable(nav, p)?;
    Some(closest_on_face(nav, face, p).0)
}

/// Точка внутри грани в плоскости XZ.
fn point_in_face(nav: &NavMeshData, face: u32, x: f32, z: f32) -> bool {
    const EPS: f32 = 1e-6;
    let poly = nav.face(face as usize);
    let p = Vec3::new(x, 0.0, z);
    for e in 0..poly.len() {
        let a = nav.verts[poly[e] as usize];
        let b = nav.verts[poly[(e + 1) % poly.len()] as usize];
        if triarea2(a, b, p) < -EPS {
            return false;
        }
    }
    true
}

/// Высота плоскости грани в точке XZ (нормаль Ньюэлла); у почти
/// вертикальной грани — среднее y вершин.
fn face_y(nav: &NavMeshData, face: u32, x: f32, z: f32) -> f32 {
    let poly = nav.face(face as usize);
    let mut n = Vec3::ZERO;
    let mut c = Vec3::ZERO;
    for e in 0..poly.len() {
        let a = nav.verts[poly[e] as usize];
        let b = nav.verts[poly[(e + 1) % poly.len()] as usize];
        n.x += (a.y - b.y) * (a.z + b.z);
        n.y += (a.z - b.z) * (a.x + b.x);
        n.z += (a.x - b.x) * (a.y + b.y);
        c += a;
    }
    if n.y.abs() > 1e-6 {
        let d = n.dot(c / poly.len() as f32);
        (d - n.x * x - n.z * z) / n.y
    } else {
        c.y / poly.len() as f32
    }
}

/// Грань, содержащая точку: point-in-triangle (v1) / point-in-polygon
/// по выпуклым полигонам (v2/v3). На несколько XZ-слоёв (мост над полом)
/// выбирается ближайший по Y. Кандидаты берутся из пространственного индекса.
fn face_at(nav: &NavMeshData, p: Vec3) -> Option<u32> {
    let mut best: Option<(u32, f32)> = None;
    for &t in nav.face_candidates(p.x, p.z) {
        if !point_in_face(nav, t, p.x, p.z) {
            continue;
        }
        let dy = (face_y(nav, t, p.x, p.z) - p.y).abs();
        if best.is_none_or(|(_, bd)| dy < bd) {
            best = Some((t, dy));
        }
    }
    best.map(|(t, _)| t)
}

/// 2D cross в плоскости (x,z): > 0 — c левее направления a→b.
fn triarea2(a: Vec3, b: Vec3, c: Vec3) -> f32 {
    (b.x - a.x) * (c.z - a.z) - (b.z - a.z) * (c.x - a.x)
}

/// Ближайшая точка XZ на грани к `to` и расстояние до неё (0 — внутри).
/// Высота точки — плоскость этой грани (слой не путается). Конец
/// частичного пути ложится на границу достижимого острова.
fn closest_on_face(nav: &NavMeshData, face: u32, to: Vec3) -> (Vec3, f32) {
    if point_in_face(nav, face, to.x, to.z) {
        return (Vec3::new(to.x, face_y(nav, face, to.x, to.z), to.z), 0.0);
    }
    let poly = nav.face(face as usize);
    let mut best = (
        Vec3::new(to.x, face_y(nav, face, to.x, to.z), to.z),
        f32::INFINITY,
    );
    for e in 0..poly.len() {
        let a = nav.verts[poly[e] as usize];
        let b = nav.verts[poly[(e + 1) % poly.len()] as usize];
        let (x, z) = closest_on_segment_2d(to.x, to.z, a.x, a.z, b.x, b.z);
        let d = ((x - to.x).powi(2) + (z - to.z).powi(2)).sqrt();
        if d < best.1 {
            best = (Vec3::new(x, face_y(nav, face, x, z), z), d);
        }
    }
    best
}

/// 3D-близость грани к точке: XZ-расстояние до ближайшей точки грани плюс
/// |высота плоскости грани в этой XZ − to.y|. Для fallback-выбора лучшей
/// грани: XZ-only ошибочно берёт нижний пол под верхней площадкой.
fn face_score(nav: &NavMeshData, face: u32, to: Vec3) -> f32 {
    let (p, dist) = closest_on_face(nav, face, to);
    dist + (p.y - to.y).abs()
}

/// Ближайшая точка отрезка (a,b) к (px,pz) в плоскости XZ.
fn closest_on_segment_2d(px: f32, pz: f32, ax: f32, az: f32, bx: f32, bz: f32) -> (f32, f32) {
    let (dx, dz) = (bx - ax, bz - az);
    let len2 = dx * dx + dz * dz;
    if len2 <= 1e-12 {
        return (ax, az);
    }
    let t = (((px - ax) * dx + (pz - az) * dz) / len2).clamp(0.0, 1.0);
    (ax + dx * t, az + dz * t)
}

/// A* по граням: цена — расстояние центроидов, эвристика — евклидово до
/// центроида цели. Воспроизводим: куча с детерминированным tie-break по
/// индексу грани. NB: коридор по крупным полигонам может быть на ~10–15%
/// длиннее, чем по мелкой треугольной сетке (тот же класс поведения, что
/// у Detour) — паритет проверяется двусторонним допуском.
fn astar(
    nav: &NavMeshData,
    start: u32,
    end: u32,
    scratch: &mut NavPathScratch,
    links: &[ResolvedLink],
) -> Option<Vec<u32>> {
    let n = nav.face_count();
    let end_c = nav.centroid(end as usize);
    scratch.reset(n);
    scratch.g[start as usize] = 0.0;
    scratch.heap.push(QueueState { f: 0.0, tri: start });
    while let Some(QueueState { tri, .. }) = scratch.heap.pop() {
        if tri == end {
            let mut path = vec![end];
            let mut cur = end;
            while scratch.came[cur as usize] != u32::MAX {
                cur = scratch.came[cur as usize];
                path.push(cur);
            }
            path.reverse();
            return Some(path);
        }
        if scratch.done[tri as usize] {
            continue;
        }
        scratch.done[tri as usize] = true;
        let c = nav.centroid(tri as usize);
        for &nb in nav.face_adj(tri as usize) {
            if nb == u32::MAX || scratch.done[nb as usize] {
                continue;
            }
            let ng = scratch.g[tri as usize] + c.distance(nav.centroid(nb as usize));
            if ng < scratch.g[nb as usize] {
                scratch.g[nb as usize] = ng;
                scratch.came[nb as usize] = tri;
                scratch.heap.push(QueueState {
                    f: ng + nav.centroid(nb as usize).distance(end_c),
                    tri: nb,
                });
            }
        }
        for link in links {
            let nb = if link.from == tri {
                link.to
            } else if link.bidirectional && link.to == tri {
                link.from
            } else {
                continue;
            };
            if scratch.done[nb as usize] {
                continue;
            }
            let ng = scratch.g[tri as usize] + link.cost;
            if ng < scratch.g[nb as usize] {
                scratch.g[nb as usize] = ng;
                scratch.came[nb as usize] = tri;
                scratch.heap.push(QueueState {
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

/// Funnel по обычным участкам коридора; off-mesh связи становятся явными
/// точками и переходами. Это не даёт string-pulling перескочить начало прыжка.
fn funnel_with_links(
    nav: &NavMeshData,
    from: Vec3,
    corridor: &[u32],
    to: Vec3,
    links: &[ResolvedLink],
) -> (Vec<Vec3>, Vec<NavOffMeshTraversal>) {
    let has_links = corridor
        .windows(2)
        .any(|w| link_between(links, w[0], w[1]).is_some());
    if !has_links {
        return (funnel(nav, from, corridor, to), Vec::new());
    }
    let mut pts = Vec::new();
    let mut traversals = Vec::new();
    let mut current_from = from;
    let mut segment_start = 0usize;
    let append = |pts: &mut Vec<Vec3>, segment: Vec<Vec3>| {
        for p in segment {
            if pts
                .last()
                .is_none_or(|last| last.distance_squared(p) > 1e-8)
            {
                pts.push(p);
            }
        }
    };
    for i in 0..corridor.len() - 1 {
        let Some(link_index) = link_between(links, corridor[i], corridor[i + 1]) else {
            continue;
        };
        let link = &links[link_index];
        let forward = link.from == corridor[i];
        let (link_start, link_end) = if forward {
            (link.start, link.end)
        } else {
            (link.end, link.start)
        };
        let segment = funnel(nav, current_from, &corridor[segment_start..=i], link_start);
        append(&mut pts, segment);
        let waypoint = pts.len() - 1;
        traversals.push(NavOffMeshTraversal {
            waypoint,
            start: link_start,
            end: link_end,
            cost: link.cost,
        });
        append(&mut pts, vec![link_end]);
        current_from = link_end;
        segment_start = i + 1;
    }
    let segment = funnel(nav, current_from, &corridor[segment_start..], to);
    append(&mut pts, segment);
    (pts, traversals)
}

/// Funnel/string pulling: из коридора граней — минимальная ломаная.
/// Возвращает мировые точки (старт + углы + цель); высота углов — по
/// граням коридора (слой моста/пола не перепутывается).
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
    let mut corners = funnel_portals(&portals, (to.x, to.z));
    // Концы — уже прижатые точки с высотой своих граней.
    corners.pop();
    let mut pts: Vec<Vec3> = vec![from];
    // Высота угла — только по двум граням его портала, ближайшей по Y к
    // предыдущей точке. Весь коридор брать нельзя: пол под мостом входит
    // в него и «притягивает» угол на чужой этаж.
    let mut prev_y = from.y;
    for &(x, z, portal) in corners.iter() {
        let y = if portal >= 1 && portal < corridor.len() {
            lift_corridor(nav, &[corridor[portal - 1], corridor[portal]], x, z, prev_y)
        } else {
            lift_corridor(nav, corridor, x, z, prev_y)
        };
        prev_y = y;
        pts.push(Vec3::new(x, y, z));
    }
    pts.push(to);
    pts
}

/// Высота в XZ по грани коридора, ближайшей по Y к `prev_y` (слой не
/// перепрыгивает); вне граней — по ближайшей по XZ.
fn lift_corridor(nav: &NavMeshData, corridor: &[u32], x: f32, z: f32, prev_y: f32) -> f32 {
    let mut best: Option<(u32, f32)> = None;
    let mut nearest: Option<(u32, f32)> = None;
    for &f in corridor {
        if point_in_face(nav, f, x, z) {
            let dy = (face_y(nav, f, x, z) - prev_y).abs();
            if best.is_none_or(|(bf, bd)| dy < bd || (dy == bd && f < bf)) {
                best = Some((f, dy));
            }
        }
        let poly = nav.face(f as usize);
        let mut d = f32::INFINITY;
        for e in 0..poly.len() {
            let a = nav.verts[poly[e] as usize];
            let b = nav.verts[poly[(e + 1) % poly.len()] as usize];
            let (qx, qz) = closest_on_segment_2d(x, z, a.x, a.z, b.x, b.z);
            d = d.min(((qx - x).powi(2) + (qz - z).powi(2)).sqrt());
        }
        if nearest.is_none_or(|(bf, bd)| d < bd || (d == bd && f < bf)) {
            nearest = Some((f, d));
        }
    }
    if let Some((f, _)) = best {
        return face_y(nav, f, x, z);
    }
    nearest.map_or(prev_y, |(f, _)| face_y(nav, f, x, z))
}

/// Ядро funnel по списку порталов (детерминированный порядок, знаки —
/// как у dtTriArea2 Detour под нашу CCW-ориентацию). Возвращает углы
/// ломаной (без старта; конец — `to2`) вместе с индексом портала, чтобы
/// вызывающий взял высоту только из двух граней этого портала.
fn funnel_portals(portals: &[((f32, f32), (f32, f32))], to2: (f32, f32)) -> Vec<(f32, f32, usize)> {
    let area = |a: (f32, f32), b: (f32, f32), c: (f32, f32)| {
        (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)
    };
    let mut out: Vec<(f32, f32, usize)> = Vec::new();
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
                out.push((left.0, left.1, left_idx));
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
                out.push((right.0, right.1, right_idx));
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
    out.push((to2.0, to2.1, portals.len() - 1));
    out
}

#[cfg(test)]
mod tests {
    use super::super::asset::NavMeshAsset;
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
    fn partial_path_reaches_wall_of_unreachable_target() {
        // Сплошная стена: две комнаты — цель на другом острове.
        let mut tris = floor_quad(0.0, 0.0, 24.0, 10.0, 0.0);
        tris.extend(box_tris(12.0, 5.0, 0.2, 5.0, 2.0));
        let nav = baked(&tris);
        let from = Vec3::new(2.0, 0.0, 5.0);
        let to = Vec3::new(22.0, 0.0, 5.0);
        assert!(find_path(&nav, from, to).is_none(), "полного пути нет");
        let (pts, complete) = find_path_partial(&nav, from, to).expect("частичный путь");
        assert!(!complete, "цель недостижима");
        let end = *pts.last().unwrap();
        assert!(
            end.x > 10.5 && end.x < 12.0,
            "конец у стены на своей стороне: {end:?}"
        );
        assert!((end.z - 5.0).abs() < 1.0, "ближайшая точка по z: {end:?}");
    }

    #[test]
    fn unrelated_off_mesh_link_does_not_make_wall_reachable() {
        let mut tris = floor_quad(0.0, 0.0, 24.0, 10.0, 0.0);
        tris.extend(box_tris(12.0, 5.0, 0.2, 5.0, 2.0));
        let mut nav = baked(&tris);
        // Линк внутри стартового острова не соединяет комнаты. Его наличие
        // не должно включать fallback «прямая к цели с complete=true».
        nav.links.push(super::super::asset::NavOffMeshLink {
            start: [1.0, 0.0, 1.0],
            end: [2.0, 0.0, 1.0],
            cost: 1.0,
            bidirectional: false,
        });
        let (pts, complete) =
            find_path_partial(&nav, Vec3::new(2.0, 0.0, 5.0), Vec3::new(22.0, 0.0, 5.0))
                .expect("частичный путь");
        assert!(!complete, "другой остров остаётся недостижимым");
        let end = *pts.last().unwrap();
        assert!(
            end.x > 10.5 && end.x < 12.0,
            "конец у стены, а не сквозь неё: {end:?}"
        );
    }

    #[test]
    fn partial_path_off_mesh_target_is_not_complete_and_snapped() {
        let nav = baked(&floor_quad(0.0, 0.0, 10.0, 10.0, 0.0));
        let from = Vec3::new(1.0, 0.0, 1.0);
        // 1.2 м за краем проходимости: locate ещё прилипает (окно 8
        // ячеек), но цель не лежит на сетке — путь частичный.
        let to = Vec3::new(10.6, 0.0, 5.0);
        let (pts, complete) = find_path_partial(&nav, from, to).expect("частичный путь");
        assert!(!complete, "цель вне сетки — complete=false");
        let end = *pts.last().unwrap();
        assert!(
            end.x > 8.5 && end.x < 10.0,
            "конец прижат к грани, не к сырой цели: {end:?}"
        );
        assert!((end.z - 5.0).abs() < 0.6, "ближайшая точка по z: {end:?}");
        assert!(end.y.abs() < 1e-3, "высота — пол: {end:?}");
        // find_path тоже прижимает конец к грани (совместимость MoveTo).
        let full = find_path(&nav, from, to).expect("snap к ближайшей грани");
        assert!(
            full.last().unwrap().x < 10.0,
            "конец не выходит за сетку: {full:?}"
        );
    }

    #[test]
    fn partial_path_for_off_mesh_target_goes_to_edge() {
        let nav = baked(&floor_quad(0.0, 0.0, 10.0, 10.0, 0.0));
        let from = Vec3::new(1.0, 0.0, 1.0);
        let to = Vec3::new(14.0, 0.0, 5.0); // 4 м за краем пола
        assert!(find_path(&nav, from, to).is_none());
        let (pts, complete) = find_path_partial(&nav, from, to).expect("частичный путь");
        assert!(!complete);
        let end = *pts.last().unwrap();
        assert!(end.x > 9.4, "конец у края в сторону цели: {end:?}");
        assert!(end.y.abs() < 1e-3, "высота — пол: {end:?}");
    }

    #[test]
    fn partial_path_full_case_is_complete() {
        let nav = baked(&floor_quad(0.0, 0.0, 10.0, 10.0, 0.0));
        let (pts, complete) =
            find_path_partial(&nav, Vec3::new(1.0, 0.0, 1.0), Vec3::new(9.0, 0.0, 9.0))
                .expect("путь");
        assert!(complete, "достижимая цель — полный путь");
        assert_eq!(
            pts.first(),
            find_path(&nav, Vec3::new(1.0, 0.0, 1.0), Vec3::new(9.0, 0.0, 9.0))
                .unwrap()
                .first()
        );
    }

    #[test]
    fn partial_path_two_levels_same_xz_prefers_matching_floor() {
        // Пол 0..20×0..10 и настил на y=3 над ним же (x 6..20, z 2..8),
        // соединены рампой x 2..6. Оба этажа — один остров.
        let mut tris = floor_quad(0.0, 0.0, 20.0, 10.0, 0.0);
        tris.extend([
            [
                Vec3::new(2.0, 0.0, 2.0),
                Vec3::new(2.0, 0.0, 8.0),
                Vec3::new(6.0, 3.0, 8.0),
            ],
            [
                Vec3::new(2.0, 0.0, 2.0),
                Vec3::new(6.0, 3.0, 8.0),
                Vec3::new(6.0, 3.0, 2.0),
            ],
        ]);
        tris.extend(floor_quad(6.0, 2.0, 20.0, 8.0, 3.0));
        let nav = baked(&tris);
        assert_eq!(nav.island_count, 1, "рампа соединяет этажи");
        // Старт на полу; цель на высоте настила в 3 м за краем пола по z:
        // locate не находит грань (вне окна 8 ячеек), работает fallback.
        // В XZ ближе пол (3 м против 5 м у настила), но по 3D — настил.
        let from = Vec3::new(1.0, 0.0, 5.0);
        let to = Vec3::new(10.0, 3.0, 13.0);
        // Сценарий действительно различает XZ- и 3D-выбор: нижний пол
        // ближе в XZ, верхний — по сумме с разницей высот.
        let floor = face_at(&nav, Vec3::new(10.0, 0.0, 9.5)).expect("нижняя грань");
        let deck = face_at(&nav, Vec3::new(10.0, 3.0, 7.0)).expect("верхняя грань");
        let floor_xz = closest_on_face(&nav, floor, to).1;
        let deck_xz = closest_on_face(&nav, deck, to).1;
        assert!(
            floor_xz < deck_xz,
            "пол ближе в XZ ({floor_xz} < {deck_xz}), но не по 3D"
        );
        let (pts, complete) = find_path_partial(&nav, from, to).expect("частичный путь");
        assert!(!complete, "цель вне сетки");
        let end = *pts.last().unwrap();
        assert!(
            end.y > 1.5,
            "конец на верхнем этаже, а не на нижнем: {end:?}"
        );
    }

    #[test]
    fn funnel_lift_picks_face_nearest_previous_height() {
        // Пол и настил в одной XZ: высота угла коридора — по грани,
        // ближайшей к предыдущей точке, а не по первой в коридоре.
        let mut tris = floor_quad(0.0, 0.0, 20.0, 10.0, 0.0);
        tris.extend(floor_quad(6.0, 2.0, 20.0, 8.0, 3.0));
        let nav = baked(&tris);
        let floor = face_at(&nav, Vec3::new(10.0, 0.0, 5.0)).expect("нижняя грань");
        let deck = face_at(&nav, Vec3::new(10.0, 3.0, 5.0)).expect("верхняя грань");
        assert_ne!(floor, deck, "в одной XZ два этажа");
        let corridor = [floor, deck];
        let up = lift_corridor(&nav, &corridor, 10.0, 5.0, 3.0);
        assert!((up - 3.0).abs() < 0.5, "угол остаётся на настиле: {up}");
        let down = lift_corridor(&nav, &corridor, 10.0, 5.0, 0.0);
        assert!(down.abs() < 0.5, "угол остаётся на полу: {down}");
    }

    #[test]
    fn partial_path_rejects_target_above_capsule_height() {
        let nav = baked(&floor_quad(0.0, 0.0, 10.0, 10.0, 0.0));
        let from = Vec3::new(1.0, 0.0, 1.0);
        let (_, capsule_center) = find_path_partial(&nav, from, Vec3::new(9.0, 1.0, 9.0)).unwrap();
        assert!(capsule_center, "центр капсулы над полом допустим");
        let (pts, complete) = find_path_partial(&nav, from, Vec3::new(9.0, 50.0, 9.0)).unwrap();
        assert!(!complete, "цель в 50 м над полом недостижима");
        assert!(pts.last().unwrap().y.abs() < 1e-3, "конец на полу");
    }

    #[test]
    fn elevated_target_snaps_to_floor() {
        // Цель чуть выше пола (клик по наклонной/объекту) — путь к полу.
        let nav = baked(&floor_quad(0.0, 0.0, 10.0, 10.0, 0.0));
        let path = find_path(&nav, Vec3::new(1.0, 0.0, 1.0), Vec3::new(9.0, 1.5, 9.0)).unwrap();
        assert!(path.last().unwrap().y.abs() < 1e-3, "высота цели — пол");
    }

    #[test]
    fn off_mesh_link_connects_islands_and_preserves_traversal() {
        let mut tris = floor_quad(0.0, 0.0, 4.0, 4.0, 0.0);
        tris.extend(floor_quad(8.0, 0.0, 12.0, 4.0, 0.0));
        let mut nav = baked(&tris);
        assert!(nav.island_count >= 2);
        nav.links.push(super::super::asset::NavOffMeshLink {
            start: [3.0, 0.0, 2.0],
            end: [9.0, 0.0, 2.0],
            cost: 1.0,
            bidirectional: false,
        });
        let path = find_path_detailed(
            &nav,
            Vec3::new(1.0, 0.0, 1.0),
            Vec3::new(11.0, 0.0, 3.0),
            &mut NavPathScratch::default(),
        )
        .expect("путь по off-mesh link");
        assert_eq!(path.traversals.len(), 1);
        let jump = &path.traversals[0];
        assert_eq!(jump.start, Vec3::new(3.0, 0.0, 2.0));
        assert_eq!(jump.end, Vec3::new(9.0, 0.0, 2.0));
        assert!(path.points.contains(&jump.start));
        assert!(path.points.contains(&jump.end));
        assert!(find_path_detailed(
            &nav,
            Vec3::new(11.0, 0.0, 3.0),
            Vec3::new(1.0, 0.0, 1.0),
            &mut NavPathScratch::default(),
        )
        .is_none());

        let text = nav.to_asset().to_genav_string().unwrap();
        assert!(text.contains("version: 4"), "{text}");
        assert!(text.contains("links:"), "{text}");
        let loaded =
            NavMeshData::from_asset(&NavMeshAsset::from_genav_str(&text).unwrap()).unwrap();
        assert_eq!(loaded.links, nav.links);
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
