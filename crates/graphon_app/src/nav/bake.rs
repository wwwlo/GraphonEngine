//! Запекание навмеша: heightfield-растеризация треугольников → фильтры
//! проходимости Recast → (этап B) distance field → watershed-регионы →
//! контуры с RDP-упрощением → полимеш (ear clipping + жадное выпуклое
//! слияние) — классические шаги 5–8 Recast, сотни выпуклых полигонов
//! вместо тысяч треугольников ячеек.
//!
//! Формат `.genav` (asset.rs) версии 2 хранит полимеш явно; загрузка
//! файлов версии 1 сохранена — старая триангуляция ячеек (`triangulate`)
//! остаётся для них нетронутой.

use std::collections::HashMap;

use glam::Vec3;

use super::asset::{pack_walk, unpack_walk, NavBakeConfig, NavMeshAsset, GENAV_VERSION};
use super::contours::trace_contours;
use super::polymesh::{build_islands, build_polymesh};
use super::regions::{build_regions, distance_field};

/// Спан колонки heightfield'а: интервал высот + флаг проходимости
/// (по уклону верхней поверхности).
#[derive(Clone, Copy, Debug)]
struct Span {
    bottom: f32,
    top: f32,
    walkable: bool,
}

/// Топология запечённой сетки: v1 — сырые треугольники ячеек, v2 —
/// полимеш Recast. Пути и оверлей ветвятся по варианту.
#[derive(Clone, Debug)]
pub enum NavTopo {
    /// v1: 2 треугольника на проходимую ячейку.
    Tris {
        tris: Vec<[u32; 3]>,
        adj: Vec<[u32; 3]>,
    },
    /// v2: выпуклые полигоны (≤6 вершин), CCW.
    Polys {
        polys: Vec<Vec<u32>>,
        adj: Vec<Vec<u32>>,
        regions: Vec<u32>,
    },
}

/// Рантайм-навмеш. Создаётся запеканием ([`bake`]) или загрузкой .genav
/// ([`NavMeshData::from_asset`]) — по версии файла выбирается топология.
#[derive(Clone, Debug)]
pub struct NavMeshData {
    pub config: NavBakeConfig,
    /// Угол сетки: x/z — минимальные координаты, y — нижняя база высот.
    pub origin: Vec3,
    pub width: u32,
    pub depth: u32,
    /// Пол ячейки (мировая y верхней проходимой поверхности);
    /// None — непроходима. Row-major, width*depth.
    pub floors: Vec<Option<f32>>,
    /// Вершины активной топологии (мировые координаты).
    pub verts: Vec<Vec3>,
    pub topo: NavTopo,
    /// Остров грани (треугольника для v1, полигона для v2).
    pub islands: Vec<u32>,
    pub island_count: u32,
}

impl NavMeshData {
    /// Число граней сетки (треугольников или полигонов).
    pub fn face_count(&self) -> usize {
        match &self.topo {
            NavTopo::Tris { tris, .. } => tris.len(),
            NavTopo::Polys { polys, .. } => polys.len(),
        }
    }

    /// Вершинные индексы грани i.
    pub fn face(&self, i: usize) -> &[u32] {
        match &self.topo {
            NavTopo::Tris { tris, .. } => &tris[i],
            NavTopo::Polys { polys, .. } => &polys[i],
        }
    }

    /// Соседи грани i за каждым ребром (u32::MAX — граница).
    pub fn face_adj(&self, i: usize) -> &[u32] {
        match &self.topo {
            NavTopo::Tris { adj, .. } => &adj[i],
            NavTopo::Polys { adj, .. } => &adj[i],
        }
    }

    /// Центроид грани.
    pub fn centroid(&self, i: usize) -> Vec3 {
        let f = self.face(i);
        let mut c = Vec3::ZERO;
        for &v in f {
            c += self.verts[v as usize];
        }
        c / f.len() as f32
    }

    /// Декод .genav: v1 — маска + высоты → старая триангуляция; v2 —
    /// сохранённый полимеш (y вершин — производная из полей сетки).
    pub fn from_asset(a: &NavMeshAsset) -> Result<Self, String> {
        let NavMeshAsset::NavMesh {
            version,
            config,
            origin,
            width,
            depth,
            walk,
            floors,
            poly_verts,
            polys,
            poly_adj,
            poly_region,
        } = a;
        if *version > GENAV_VERSION {
            return Err(format!(
                "genav версии {version} не поддержан (макс {GENAV_VERSION})"
            ));
        }
        let cells = (*width * *depth) as usize;
        let mask = unpack_walk(walk, cells)?;
        if floors.len() != mask.iter().filter(|&&w| w).count() {
            return Err(format!(
                "genav: {} высот вместо {}",
                floors.len(),
                mask.iter().filter(|&&w| w).count()
            ));
        }
        let mut grid = vec![None::<f32>; cells];
        let mut it = floors.iter();
        for (g, &w) in grid.iter_mut().zip(&mask) {
            if w {
                *g = Some(*it.next().unwrap());
            }
        }
        let origin = Vec3::from_array(*origin);
        if *version == 1 {
            return Ok(triangulate(*config, origin, *width, *depth, grid));
        }
        // v2: полимеш из файла; соседство хранится — доверяем с валидацией.
        if polys.is_empty() {
            return Err("genav v2: пустой полимеш".into());
        }
        if polys.len() != poly_adj.len() || polys.len() != poly_region.len() {
            return Err(format!(
                "genav v2: полигонов {}, adj {}, регионов {}",
                polys.len(),
                poly_adj.len(),
                poly_region.len()
            ));
        }
        let cs = config.cell_size;
        let mut verts = Vec::with_capacity(poly_verts.len());
        for [x, z] in poly_verts {
            let cx = ((*x - origin.x) / cs).round() as i64;
            let cz = ((*z - origin.z) / cs).round() as i64;
            let h = corner_height(
                &grid,
                *width as usize,
                *depth as usize,
                config.max_climb,
                cx,
                cz,
            )
            .unwrap_or(origin.y);
            verts.push(Vec3::new(*x, h, *z));
        }
        for (pi, p) in polys.iter().enumerate() {
            if p.len() < 3 {
                return Err(format!("genav v2: полигон {pi} вырожден"));
            }
            if poly_adj[pi].len() != p.len() {
                return Err(format!("genav v2: adj[{pi}] != числу вершин"));
            }
            for &v in p {
                if v as usize >= verts.len() {
                    return Err(format!("genav v2: вершина {v} вне списка"));
                }
            }
        }
        let mut adj = poly_adj.clone();
        gate_adj_by_climb(
            &verts,
            polys,
            &mut adj,
            &grid,
            *width as usize,
            *depth as usize,
            origin,
            cs,
            config.max_climb,
        );
        let (islands, island_count) = build_islands(polys, &adj);
        Ok(NavMeshData {
            config: *config,
            origin,
            width: *width,
            depth: *depth,
            floors: grid,
            verts,
            topo: NavTopo::Polys {
                polys: polys.clone(),
                adj,
                regions: poly_region.clone(),
            },
            islands,
            island_count,
        })
    }

    /// Кодирование в ассет .genav (версия — по топологии: v1-данные
    /// перезаписываются как v1 без полимеш-полей).
    pub fn to_asset(&self) -> NavMeshAsset {
        let walk: Vec<bool> = self.floors.iter().map(|f| f.is_some()).collect();
        let mut asset = NavMeshAsset::NavMesh {
            version: GENAV_VERSION,
            config: self.config,
            origin: self.origin.to_array(),
            width: self.width,
            depth: self.depth,
            walk: pack_walk(&walk),
            floors: self.floors.iter().flatten().copied().collect(),
            poly_verts: Vec::new(),
            polys: Vec::new(),
            poly_adj: Vec::new(),
            poly_region: Vec::new(),
        };
        match (&mut asset, &self.topo) {
            (
                NavMeshAsset::NavMesh {
                    poly_verts,
                    polys,
                    poly_adj,
                    poly_region,
                    ..
                },
                NavTopo::Polys {
                    polys: p,
                    adj,
                    regions,
                },
            ) => {
                *poly_verts = self.verts.iter().map(|v| [v.x, v.z]).collect();
                *polys = p.clone();
                *poly_adj = adj.clone();
                *poly_region = regions.clone();
            }
            (NavMeshAsset::NavMesh { version, .. }, NavTopo::Tris { .. }) => {
                *version = 1;
            }
        }
        asset
    }

    pub fn walkable_cells(&self) -> usize {
        self.floors.iter().filter(|f| f.is_some()).count()
    }

    /// Площадь проходимой поверхности, м².
    pub fn area_m2(&self) -> f32 {
        self.walkable_cells() as f32 * self.config.cell_size * self.config.cell_size
    }

    /// Высота пола в мировой точке (ближайшая проходимая ячейка).
    pub fn sample_floor(&self, x: f32, z: f32) -> Option<f32> {
        let cx = ((x - self.origin.x) / self.config.cell_size).floor() as i64;
        let cz = ((z - self.origin.z) / self.config.cell_size).floor() as i64;
        for r in 0..=8i64 {
            for dz in -r..=r {
                for dx in -r..=r {
                    if dx.abs().max(dz.abs()) != r {
                        continue;
                    }
                    let (nx, nz) = (cx + dx, cz + dz);
                    if nx >= 0 && nz >= 0 && nx < self.width as i64 && nz < self.depth as i64 {
                        if let Some(f) =
                            self.floors[nz as usize * self.width as usize + nx as usize]
                        {
                            return Some(f);
                        }
                    }
                }
            }
        }
        None
    }
}

/// Высота угла сетки: соседние проходимые ячейки кластеризуются по
/// высоте (порог climb — угол пол-платформа не усредняется в «рампу»),
/// берётся среднее самого многочисленного кластера (при равенстве —
/// низшего). Общий для v1 (`triangulate`) и v2 (высоты полимеша).
fn corner_height(
    grid: &[Option<f32>],
    width: usize,
    depth: usize,
    climb: f32,
    x: i64,
    z: i64,
) -> Option<f32> {
    let mut hs: Vec<f32> = Vec::new();
    for (cx, cz) in [(x - 1, z - 1), (x, z - 1), (x - 1, z), (x, z)] {
        if cx < 0 || cz < 0 || cx >= width as i64 || cz >= depth as i64 {
            continue;
        }
        if let Some(f) = grid[cz as usize * width as usize + cx as usize] {
            hs.push(f);
        }
    }
    if hs.is_empty() {
        return None;
    }
    hs.sort_by(|a, b| a.total_cmp(b));
    let mut best: Vec<f32> = Vec::new();
    let mut cur: Vec<f32> = vec![hs[0]];
    for &h in &hs[1..] {
        if h - cur.last().copied().unwrap() <= climb {
            cur.push(h);
        } else {
            if cur.len() > best.len() {
                best = cur.clone();
            }
            cur = vec![h];
        }
    }
    if cur.len() > best.len() {
        best = cur;
    }
    Some(best.iter().sum::<f32>() / best.len() as f32)
}

/// Шаги 1–4 Recast: растеризация → слияние спанов → фильтр уступов →
/// эрозия радиусом агента. Результат — сетка полов (вход шагов 5–8).
fn build_grid(
    triangles: &[[Vec3; 3]],
    config: &NavBakeConfig,
) -> Result<(Vec<Option<f32>>, Vec3, u32, u32), String> {
    let cs = config.cell_size;
    if !(cs > 0.0) || !(config.cell_height > 0.0) || !(config.radius >= 0.0) {
        return Err("навмеш: невалидный конфиг (cell_size/cell_height/radius)".into());
    }
    if triangles.is_empty() {
        return Err("навмеш: нет треугольников (статическая геометрия пуста)".into());
    }
    // Границы + отступ: эрозия и фильтр уступов едят кольцо у края,
    // сетка должна простираться за геометрию (Recast borderSize).
    let pad = config.radius + cs * 2.0;
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for tri in triangles {
        for v in tri {
            min = min.min(*v);
            max = max.max(*v);
        }
    }
    min.x -= pad;
    min.z -= pad;
    max.x += pad;
    max.z += pad;
    let width = ((max.x - min.x) / cs).ceil() as u32 + 1;
    let depth = ((max.z - min.z) / cs).ceil() as u32 + 1;
    if width < 3 || depth < 3 {
        return Err("навмеш: геометрия меньше одной ячейки".into());
    }
    let origin = Vec3::new(min.x, min.y - config.cell_height, min.z);
    let cells = (width * depth) as usize;

    // 1–2. Растеризация в спаны + слияние.
    let mut columns: Vec<Vec<Span>> = vec![Vec::new(); cells];
    let merge_eps = config.cell_height * 0.5;
    for tri in triangles {
        rasterize_tri(tri, config, origin, width, depth, cs, &mut columns);
    }
    let mut floors = vec![None::<f32>; cells];
    let ceil_eps = config.cell_height * 0.5;
    for (col, spans) in columns.iter_mut().enumerate() {
        if spans.is_empty() {
            continue;
        }
        spans.sort_by(|a, b| a.bottom.total_cmp(&b.bottom));
        let mut merged: Vec<Span> = Vec::with_capacity(spans.len());
        for s in spans.drain(..) {
            if let Some(last) = merged.last_mut() {
                if s.bottom <= last.top + merge_eps {
                    // Перекрытие по вертикали: топ — вышестоящего,
                    // проходимость — поверхности топа.
                    if s.top > last.top {
                        last.top = s.top;
                        last.walkable = s.walkable;
                    }
                    continue;
                }
            }
            merged.push(s);
        }
        // Фильтр низкого потолка: над проходимым спаном должен быть
        // просвет не меньше роста агента.
        for i in 0..merged.len() {
            if !merged[i].walkable {
                continue;
            }
            let headroom = merged
                .get(i + 1)
                .map_or(f32::INFINITY, |above| above.bottom - merged[i].top);
            if headroom < config.height - ceil_eps {
                merged[i].walkable = false;
            }
        }
        // Пол колонки — верхний проходимый спан (мосты над низом
        // выигрывают: низ под низким мостом убит фильтром потолка).
        floors[col] = merged.iter().rev().find(|s| s.walkable).map(|s| s.top);
    }

    // 3. Фильтр уступов: ячейка жива, только если у соседа пол в
    // пределах max_climb (по модулю). Кольцо у обрывов и стен очищается.
    let climb = config.max_climb + ceil_eps;
    let mut ledged = floors.clone();
    for z in 0..depth as i64 {
        for x in 0..width as i64 {
            let i = (z as usize) * width as usize + x as usize;
            let Some(f) = floors[i] else { continue };
            let mut connected = false;
            for (dx, dz) in [(1i64, 0i64), (-1, 0), (0, 1), (0, -1)] {
                let (nx, nz) = (x + dx, z + dz);
                if nx < 0 || nz < 0 || nx >= width as i64 || nz >= depth as i64 {
                    continue;
                }
                if let Some(g) = floors[nz as usize * width as usize + nx as usize] {
                    if (g - f).abs() <= climb {
                        connected = true;
                        break;
                    }
                }
            }
            if !connected {
                ledged[i] = None;
            }
        }
    }

    // 4. Эрозия радиусом агента: BFS от непроходимых колонок, всё в
    // пределах radius по ячейкам срезается (корпус агента — не точка).
    let mut grid = ledged;
    if config.radius > 0.0 {
        let erode_cells = (config.radius / cs).ceil() as i32;
        let mut dist = vec![i32::MAX; cells];
        let mut queue: std::collections::VecDeque<usize> = std::collections::VecDeque::new();
        for (i, f) in grid.iter().enumerate() {
            if f.is_none() {
                dist[i] = 0;
                queue.push_back(i);
            }
        }
        while let Some(i) = queue.pop_front() {
            if dist[i] >= erode_cells {
                continue;
            }
            let x = (i % width as usize) as i64;
            let z = (i / width as usize) as i64;
            for (dx, dz) in [(1i64, 0i64), (-1, 0), (0, 1), (0, -1)] {
                let (nx, nz) = (x + dx, z + dz);
                if nx < 0 || nz < 0 || nx >= width as i64 || nz >= depth as i64 {
                    continue;
                }
                let ni = nz as usize * width as usize + nx as usize;
                if dist[ni] == i32::MAX {
                    dist[ni] = dist[i] + 1;
                    queue.push_back(ni);
                }
            }
        }
        for (i, d) in dist.iter().enumerate() {
            if *d <= erode_cells && grid[i].is_some() {
                grid[i] = None;
            }
        }
    }

    Ok((grid, origin, width, depth))
}

/// Запекание навмеша из мирового треугольного супа (статическая
/// геометрия сцены, трансформы уже применены). Пайплайн: шаги 1–4
/// (`build_grid`) → поле дистанций → watershed-регионы → контуры с
/// RDP → полимеш. Пустой суп — ошибка.
pub fn bake(triangles: &[[Vec3; 3]], config: &NavBakeConfig) -> Result<NavMeshData, String> {
    let (grid, origin, width, depth) = build_grid(triangles, config)?;
    Ok(polymesh_from_grid(*config, origin, width, depth, grid))
}

/// v1-запекание (тесты паритета): те же шаги 1–4, но финал — сырой
/// `triangulate` этапа A.
#[cfg(test)]
pub(crate) fn bake_v1(
    triangles: &[[Vec3; 3]],
    config: &NavBakeConfig,
) -> Result<NavMeshData, String> {
    let (grid, origin, width, depth) = build_grid(triangles, config)?;
    Ok(triangulate(*config, origin, width, depth, grid))
}

/// Шаги 5–8 Recast: distance field → регионы → контуры → полимеш.
fn polymesh_from_grid(
    config: NavBakeConfig,
    origin: Vec3,
    width: u32,
    depth: u32,
    grid: Vec<Option<f32>>,
) -> NavMeshData {
    let w = width as usize;
    let d = depth as usize;
    let walk: Vec<bool> = grid.iter().map(|f| f.is_some()).collect();
    let dist = distance_field(&walk, w, d);
    let regs = build_regions(
        &walk,
        &dist,
        w,
        d,
        config.region_min_area,
        &grid,
        config.max_climb,
    );
    let loops = trace_contours(&regs, &walk, w, d, config.simplify_error);
    let mesh = build_polymesh(&loops);
    let cs = config.cell_size;
    let verts: Vec<Vec3> = mesh
        .verts
        .iter()
        .map(|&(cx, cz)| {
            let h = corner_height(&grid, w, d, config.max_climb, cx as i64, cz as i64)
                .unwrap_or(origin.y);
            Vec3::new(origin.x + cx as f32 * cs, h, origin.z + cz as f32 * cs)
        })
        .collect();
    // Гейт соседства по высоте: контуры соседних компонент (платформа/пол)
    // делят геометрический сегмент, но перепад выше climb — портала нет.
    let mut adj = mesh.adj;
    gate_adj_by_climb(
        &verts,
        &mesh.polys,
        &mut adj,
        &grid,
        w,
        d,
        origin,
        cs,
        config.max_climb,
    );
    let (islands, island_count) = build_islands(&mesh.polys, &adj);
    NavMeshData {
        config,
        origin,
        width,
        depth,
        floors: grid,
        verts,
        topo: NavTopo::Polys {
            polys: mesh.polys,
            adj,
            regions: mesh.regions,
        },
        islands,
        island_count,
    }
}

/// Соседство полигонов через общее ребро гейтится высотой (как у v1):
/// ребро режется, если у КАКОЙ-ЛИБО пары соседних клеток по его сторонам
/// пол отличается больше чем на climb (платформа над полом не получает
/// портал, хотя её контур геометрически прилегает к контуру пола). Ось
/// ребро разбивается на единичные сегменты и смотрятся пола двух клеток
/// по сторонам; диагональные хорды (RDP-скосы) проверяются высотами
/// вершин (клеточная семантика у диагоналей не определена — скосы
/// короткие, вершинная проверка достаточна).
#[allow(clippy::too_many_arguments)]
fn gate_adj_by_climb(
    verts: &[Vec3],
    polys: &[Vec<u32>],
    adj: &mut [Vec<u32>],
    grid: &[Option<f32>],
    width: usize,
    depth: usize,
    origin: Vec3,
    cs: f32,
    climb: f32,
) {
    let corner = |v: Vec3| -> (i64, i64) {
        (
            ((v.x - origin.x) / cs).round() as i64,
            ((v.z - origin.z) / cs).round() as i64,
        )
    };
    let cell_floor = |x: i64, z: i64| -> Option<f32> {
        if x >= 0 && z >= 0 && x < width as i64 && z < depth as i64 {
            grid[z as usize * width + x as usize]
        } else {
            None
        }
    };
    // Вершинные высоты диагоналей — среднее полов прилегающих клеток.
    let mut corner_hs: std::collections::HashMap<(i64, i64), f32> =
        std::collections::HashMap::new();
    let mut corner_h = |c: (i64, i64)| -> f32 {
        *corner_hs.entry(c).or_insert_with(|| {
            let mut hs: Vec<f32> = Vec::new();
            for (dx, dz) in [(-1, -1), (0, -1), (-1, 0), (0, 0)] {
                if let Some(f) = cell_floor(c.0 + dx, c.1 + dz) {
                    hs.push(f);
                }
            }
            hs.iter().sum::<f32>() / hs.len().max(1) as f32
        })
    };
    // Пара полов по сторонам единичного сегмента осевого ребра.
    let mut seg_ok = |a: (i64, i64), b: (i64, i64)| -> bool {
        if a.0 == b.0 {
            // Вертикальное ребро (x = const): клетки запад/восток.
            let (z0, z1) = (a.1.min(b.1), a.1.max(b.1));
            (z0..z1).all(|z| match (cell_floor(a.0 - 1, z), cell_floor(a.0, z)) {
                (Some(f1), Some(f2)) => (f1 - f2).abs() <= climb,
                _ => true,
            })
        } else if a.1 == b.1 {
            // Горизонтальное: клетки север/юг.
            let (x0, x1) = (a.0.min(b.0), a.0.max(b.0));
            (x0..x1).all(|x| match (cell_floor(x, a.1 - 1), cell_floor(x, a.1)) {
                (Some(f1), Some(f2)) => (f1 - f2).abs() <= climb,
                _ => true,
            })
        } else {
            // Диагональная хорда — по высотам вершин.
            (corner_h(a) - corner_h(b)).abs() <= climb
        }
    };
    let mut cuts: Vec<(usize, usize)> = Vec::new();
    for (pi, p) in polys.iter().enumerate() {
        for e in 0..p.len() {
            let nb = adj[pi][e];
            if nb == u32::MAX {
                continue;
            }
            let ca = corner(verts[p[e] as usize]);
            let cb = corner(verts[p[(e + 1) % p.len()] as usize]);
            if !seg_ok(ca, cb) {
                cuts.push((pi, e));
            }
        }
    }
    for (pi, e) in cuts {
        let nb = adj[pi][e];
        adj[pi][e] = u32::MAX;
        let (a, b) = (polys[pi][e], polys[pi][(e + 1) % polys[pi].len()]);
        if nb != u32::MAX && (nb as usize) < polys.len() {
            let q = &polys[nb as usize];
            for e2 in 0..q.len() {
                if q[e2] == b && q[(e2 + 1) % q.len()] == a {
                    adj[nb as usize][e2] = u32::MAX;
                    break;
                }
            }
        }
    }
}

/// Растеризация одного треугольника: клип к XZ-ячейкам сетки, спан —
/// интервал высот клипнутого полигона. Уклон: нормаль CCW-вверх.
fn rasterize_tri(
    tri: &[Vec3; 3],
    config: &NavBakeConfig,
    origin: Vec3,
    width: u32,
    depth: u32,
    cs: f32,
    columns: &mut [Vec<Span>],
) {
    let (a, b, c) = (tri[0], tri[1], tri[2]);
    let n = (b - a).cross(c - a);
    let nl = n.length();
    if nl < 1e-9 {
        return;
    }
    let walkable = n.y / nl >= config.max_slope_deg.to_radians().cos();
    let min_x = ((a.x.min(b.x).min(c.x) - origin.x) / cs).floor() as i64;
    let max_x = ((a.x.max(b.x).max(c.x) - origin.x) / cs).ceil() as i64;
    let min_z = ((a.z.min(b.z).min(c.z) - origin.z) / cs).floor() as i64;
    let max_z = ((a.z.max(b.z).max(c.z) - origin.z) / cs).ceil() as i64;
    for z in min_z.max(0)..=max_z.min(depth as i64 - 1) {
        for x in min_x.max(0)..=max_x.min(width as i64 - 1) {
            let x0 = origin.x + x as f32 * cs;
            let z0 = origin.z + z as f32 * cs;
            let Some(poly) = clip_to_cell(&[a, b, c], x0, z0, cs) else {
                continue;
            };
            let bottom = poly.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
            let top = poly.iter().map(|p| p.y).fold(f32::NEG_INFINITY, f32::max);
            if top < bottom {
                continue;
            }
            columns[z as usize * width as usize + x as usize].push(Span {
                bottom,
                top,
                walkable,
            });
        }
    }
}

/// Клип 3D-треугольника к XZ-квадрату ячейки (Sutherland–Hodgman по
/// четырём плоскостям, y интерполируется). None — нет пересечения.
fn clip_to_cell(tri: &[Vec3; 3], x0: f32, z0: f32, cs: f32) -> Option<Vec<Vec3>> {
    let x1 = x0 + cs;
    let z1 = z0 + cs;
    let mut poly = tri.to_vec();
    // (ось, граница, держать >= границы?)
    let planes = [
        (0usize, x0, true),
        (0, x1, false),
        (2, z0, true),
        (2, z1, false),
    ];
    for (axis, bound, keep_ge) in planes {
        if poly.is_empty() {
            return None;
        }
        let get = |p: &Vec3| if axis == 0 { p.x } else { p.z };
        let inside = |p: &Vec3| {
            if keep_ge {
                get(p) >= bound - 1e-9
            } else {
                get(p) <= bound + 1e-9
            }
        };
        let mut out: Vec<Vec3> = Vec::with_capacity(poly.len() + 1);
        let mut prev = poly.last().unwrap();
        let mut prev_in = inside(prev);
        for cur in &poly {
            let cur_in = inside(cur);
            if cur_in != prev_in {
                let t = (bound - get(prev)) / (get(cur) - get(prev));
                out.push(prev.lerp(*cur, t));
            }
            if cur_in {
                out.push(*cur);
            }
            prev = cur;
            prev_in = cur_in;
        }
        poly = out;
    }
    if poly.len() >= 3 {
        Some(poly)
    } else {
        None
    }
}

/// v1-триангуляция сетки полов: углы сетки → треугольники (2 на
/// ячейку, CCW в (x,z)) → соседство по рёбрам (гейт по max_climb) →
/// острова. Остаётся для загрузки .genav версии 1 и тестов паритета.
fn triangulate(
    config: NavBakeConfig,
    origin: Vec3,
    width: u32,
    depth: u32,
    grid: Vec<Option<f32>>,
) -> NavMeshData {
    let cs = config.cell_size;
    let cw = width as usize + 1;
    let climb = config.max_climb;
    let mut verts = vec![origin; cw * (depth as usize + 1)];
    for z in 0..=depth as i64 {
        for x in 0..=width as i64 {
            let Some(h) = corner_height(&grid, width as usize, depth as usize, climb, x, z) else {
                continue;
            };
            verts[z as usize * cw + x as usize] =
                Vec3::new(origin.x + x as f32 * cs, h, origin.z + z as f32 * cs);
        }
    }
    // Треугольники: (c00,c10,c11) и (c00,c11,c01) — CCW в (x,z).
    let corner = |x: u32, z: u32| -> u32 { z * cw as u32 + x };
    let mut tris: Vec<[u32; 3]> = Vec::new();
    let mut cells_of: Vec<(u32, u32)> = Vec::new();
    for z in 0..depth {
        for x in 0..width {
            if grid[z as usize * width as usize + x as usize].is_none() {
                continue;
            }
            let (c00, c10) = (corner(x, z), corner(x + 1, z));
            let (c11, c01) = (corner(x + 1, z + 1), corner(x, z + 1));
            tris.push([c00, c10, c11]);
            tris.push([c00, c11, c01]);
            cells_of.push((x, z));
            cells_of.push((x, z));
        }
    }
    // Соседство: ребро (мин, макс угла) → первый увидевший треугольник.
    // Гейт по высоте: платформа на столбах не сшивается с полом.
    let cell_floor = |x: u32, z: u32| grid[z as usize * width as usize + x as usize];
    let mut edges: HashMap<(u32, u32), (u32, u8, f32)> = HashMap::with_capacity(tris.len() * 3);
    let mut adj = vec![[u32::MAX; 3]; tris.len()];
    for (t, (tri, (cx, cz))) in tris.iter().zip(cells_of.iter()).enumerate() {
        let f = cell_floor(*cx, *cz).unwrap_or(origin.y);
        for e in 0..3 {
            let (a, b) = (tri[e], tri[(e + 1) % 3]);
            let key = if a < b { (a, b) } else { (b, a) };
            if let Some((ot, oe, of)) = edges.remove(&key) {
                if (of - f).abs() <= climb {
                    adj[t][e] = ot;
                    adj[ot as usize][oe as usize] = t as u32;
                }
            } else {
                edges.insert(key, (t as u32, e as u8, f));
            }
        }
    }
    // Острова: обход в ширину по соседству.
    let mut islands = vec![u32::MAX; tris.len()];
    let mut island_count = 0u32;
    let mut queue = std::collections::VecDeque::new();
    for t in 0..tris.len() {
        if islands[t] != u32::MAX {
            continue;
        }
        islands[t] = island_count;
        queue.push_back(t);
        while let Some(i) = queue.pop_front() {
            for &nb in &adj[i] {
                if nb != u32::MAX && islands[nb as usize] == u32::MAX {
                    islands[nb as usize] = island_count;
                    queue.push_back(nb as usize);
                }
            }
        }
        island_count += 1;
    }
    NavMeshData {
        config,
        origin,
        width,
        depth,
        floors: grid,
        verts,
        topo: NavTopo::Tris { tris, adj },
        islands,
        island_count,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Пол-прямоугольник из двух треугольников (y=h, нормаль вверх).
    fn floor_quad(x0: f32, z0: f32, x1: f32, z1: f32, h: f32) -> Vec<[Vec3; 3]> {
        let (a, b, c, d) = (
            Vec3::new(x0, h, z0),
            Vec3::new(x0, h, z1),
            Vec3::new(x1, h, z1),
            Vec3::new(x1, h, z0),
        );
        vec![[a, b, c], [a, c, d]]
    }

    /// Бокс (6 граней из 12 треугольников) — стены/препятствия.
    fn box_tris(cx: f32, cz: f32, hx: f32, hz: f32, h: f32, base: f32) -> Vec<[Vec3; 3]> {
        let (x0, x1, z0, z1) = (cx - hx, cx + hx, cz - hz, cz + hz);
        let corners = [
            Vec3::new(x0, base, z0),
            Vec3::new(x1, base, z0),
            Vec3::new(x1, base, z1),
            Vec3::new(x0, base, z1),
            Vec3::new(x0, base + h, z0),
            Vec3::new(x1, base + h, z0),
            Vec3::new(x1, base + h, z1),
            Vec3::new(x0, base + h, z1),
        ];
        let quads = [
            (0, 1, 2, 3), // низ
            (7, 6, 5, 4), // верх
            (1, 0, 4, 5), // -z
            (3, 2, 6, 7), // +z
            (0, 3, 7, 4), // -x
            (2, 1, 5, 6), // +x
        ];
        let mut out = Vec::new();
        for (a, b, c, d) in quads {
            let (a, b, c, d) = (corners[a], corners[b], corners[c], corners[d]);
            out.push([a, b, c]);
            out.push([a, c, d]);
        }
        out
    }

    /// YAML .genav версии 1 (этап A): только маска + высоты.
    const GENAV_V1_FIXTURE: &str = "\
kind: navmesh
version: 1
config:
  radius: 0.3
  height: 1.8
  max_slope_deg: 45.0
  max_climb: 0.4
  cell_size: 0.2
  cell_height: 0.1
origin:
- 0.0
- -0.1
- 0.0
width: 10
depth: 10
walk: fffffffffffffffffffffffff
floors:
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
- 0.0
";

    #[test]
    fn genav_v1_fixture_loads_triangle_topology() {
        let asset = NavMeshAsset::from_genav_str(GENAV_V1_FIXTURE).unwrap();
        let nav = NavMeshData::from_asset(&asset).unwrap();
        match &nav.topo {
            NavTopo::Tris { tris, adj } => {
                assert_eq!(tris.len(), 100 * 2, "10×10 ячеек → 200 треуг.");
                assert!(adj.iter().flatten().filter(|&&a| a != u32::MAX).count() > 0);
            }
            NavTopo::Polys { .. } => panic!("v1 должен дать треугольники"),
        }
        assert_eq!(nav.island_count, 1);
        // Путь по v1-сетке работает.
        let p =
            super::super::path::find_path(&nav, Vec3::new(0.5, 0.0, 0.5), Vec3::new(1.5, 0.0, 1.5));
        assert!(p.is_some(), "путь по v1-фикстуре");
    }

    #[test]
    fn flat_floor_bakes_single_quad() {
        let tris = floor_quad(0.0, 0.0, 10.0, 10.0, 0.0);
        let nav = bake(&tris, &NavBakeConfig::default()).unwrap();
        assert!(
            nav.walkable_cells() > 1000,
            "ячеек: {}",
            nav.walkable_cells()
        );
        match &nav.topo {
            NavTopo::Polys { polys, .. } => {
                assert_eq!(polys.len(), 1, "плоский пол — один полигон: {polys:?}");
                assert_eq!(polys[0].len(), 4);
            }
            NavTopo::Tris { .. } => panic!("bake() должен давать полимеш"),
        }
        assert!(
            nav.face_count() * 4 <= nav.walkable_cells(),
            "полигонов в ≥4 раза меньше ячеек"
        );
        assert_eq!(nav.island_count, 1, "плоский пол — один остров");
        assert!(nav.floors.iter().flatten().all(|&f| f.abs() < 1e-4));
    }

    #[test]
    fn slope_gate_by_config() {
        // Рампа 10 м на 5 м подъёма (~26.6°) — проходима при 45°, нет при 20°.
        let rise = 5.0;
        let run = 10.0;
        let ramp = vec![
            [
                Vec3::new(0.0, 0.0, 0.0),
                Vec3::new(0.0, 0.0, 4.0),
                Vec3::new(run, rise, 4.0),
            ],
            [
                Vec3::new(0.0, 0.0, 0.0),
                Vec3::new(run, rise, 4.0),
                Vec3::new(run, rise, 0.0),
            ],
        ];
        let gentle = bake(&ramp, &NavBakeConfig::default()).unwrap();
        assert!(gentle.walkable_cells() > 0, "26.6° < 45° — проходимо");
        let strict = bake(
            &ramp,
            &NavBakeConfig {
                max_slope_deg: 20.0,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(strict.walkable_cells(), 0, "26.6° > 20° — пусто");
    }

    #[test]
    fn floating_platform_is_separate_island() {
        // Пол 12×12 и «левая» платформа 3×3 на высоте 3 — остров: связность
        // регионов и порталы гейтятся max_climb (платформа ≠ пол).
        let mut tris = floor_quad(0.0, 0.0, 12.0, 12.0, 0.0);
        tris.extend(floor_quad(4.0, 4.0, 7.0, 7.0, 3.0));
        let nav = bake(&tris, &NavBakeConfig::default()).unwrap();
        assert!(
            nav.island_count >= 2,
            "пол + платформа: островов {}",
            nav.island_count
        );
        // Путь с пола на платформу невозможен (перепад 3 м > climb).
        assert!(
            super::super::path::find_path(&nav, Vec3::new(2.0, 0.0, 2.0), Vec3::new(5.5, 3.0, 5.5))
                .is_none(),
            "платформа недостижима без рампы"
        );
    }

    #[test]
    fn thin_pillar_eroded() {
        // Колонна 0.3×0.3 (тоньше диаметра агента 0.6) в центре пола.
        let mut tris = floor_quad(0.0, 0.0, 10.0, 10.0, 0.0);
        tris.extend(box_tris(5.0, 5.0, 0.15, 0.15, 2.0, 0.0));
        let full = bake(
            &floor_quad(0.0, 0.0, 10.0, 10.0, 0.0),
            &NavBakeConfig::default(),
        )
        .unwrap();
        let nav = bake(&tris, &NavBakeConfig::default()).unwrap();
        assert!(
            nav.walkable_cells() < full.walkable_cells(),
            "эрозия срезала клетки у колонны"
        );
        let cs = nav.config.cell_size;
        let px = 5.0f32;
        let pz = 5.0f32;
        let cx = ((px - nav.origin.x) / cs) as usize;
        let cz = ((pz - nav.origin.z) / cs) as usize;
        assert!(
            nav.floors[cz * nav.width as usize + cx].is_none(),
            "центр колонны непроходим"
        );
    }

    #[test]
    fn wall_top_not_connected_to_floor() {
        // Стена поперёк пола: верх стены — проходимый спан, но остров
        // отрезан фильтром уступов — пути «через стену» нет.
        let mut tris = floor_quad(0.0, 0.0, 20.0, 10.0, 0.0);
        tris.extend(box_tris(10.0, 5.0, 0.2, 5.0, 2.0, 0.0));
        let nav = bake(&tris, &NavBakeConfig::default()).unwrap();
        assert!(nav.island_count >= 2, "пол разрезан стеной");
    }

    #[test]
    fn asset_round_trip_matches_runtime() {
        let mut tris = floor_quad(0.0, 0.0, 8.0, 6.0, 0.0);
        tris.extend(box_tris(4.0, 3.0, 0.5, 0.5, 1.5, 0.0));
        let nav = bake(&tris, &NavBakeConfig::default()).unwrap();
        let text = nav.to_asset().to_genav_string().unwrap();
        assert!(text.contains("version: 2"), "запись v2: {text}");
        let parsed = NavMeshAsset::from_genav_str(&text).unwrap();
        let nav2 = NavMeshData::from_asset(&parsed).unwrap();
        assert_eq!(nav.verts, nav2.verts);
        assert_eq!(nav.islands, nav2.islands);
        assert_eq!(nav.island_count, nav2.island_count);
        match (&nav.topo, &nav2.topo) {
            (
                NavTopo::Polys {
                    polys: p1,
                    adj: a1,
                    regions: r1,
                },
                NavTopo::Polys {
                    polys: p2,
                    adj: a2,
                    regions: r2,
                },
            ) => {
                assert_eq!(p1, p2);
                assert_eq!(a1, a2);
                assert_eq!(r1, r2);
            }
            _ => panic!("полимеш ожидался с двух сторон"),
        }
        assert!((nav.area_m2() - nav2.area_m2()).abs() < 1e-3);
    }

    #[test]
    fn v1_asset_keeps_byte_shape_without_poly_fields() {
        // to_asset от v1-данных пишет version: 1 и НЕ пишет полимеш-поля.
        let asset = NavMeshAsset::from_genav_str(GENAV_V1_FIXTURE).unwrap();
        let nav = NavMeshData::from_asset(&asset).unwrap();
        let text = nav.to_asset().to_genav_string().unwrap();
        assert!(text.contains("version: 1"), "{text}");
        assert!(!text.contains("poly_verts"), "{text}");
        let back = NavMeshAsset::from_genav_str(&text).unwrap();
        let nav2 = NavMeshData::from_asset(&back).unwrap();
        assert_eq!(nav.verts, nav2.verts);
        assert_eq!(nav.island_count, nav2.island_count);
    }

    #[test]
    fn empty_triangles_error() {
        assert!(bake(&[], &NavBakeConfig::default()).is_err());
    }
}
