//! Запекание навмеша: heightfield-растеризация треугольников → фильтры
//! проходимости Recast → (этап B) distance field → watershed-регионы →
//! контуры с RDP-упрощением → полимеш (ear clipping + жадное выпуклое
//! слияние) — классические шаги 5–8 Recast, сотни выпуклых полигонов
//! вместо тысяч треугольников ячеек.
//!
//! Формат `.genav` (asset.rs) версии 4 хранит полимеш и off-mesh связи;
//! загрузка файлов версий 1–3 сохранена.

use std::collections::HashMap;

use glam::Vec3;

use super::asset::{
    pack_walk, unpack_walk, NavBakeConfig, NavMeshAsset, NavOffMeshLink, GENAV_VERSION,
};
use super::contours::trace_contours_with_floors;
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
    /// Проходимые полы ячейки (мировые y верхних поверхностей спанов),
    /// по возрастанию; пусто — колонка непроходима. Row-major, width*depth.
    /// Несколько значений — несколько уровней (пол под мостом + настил).
    pub floors: Vec<Vec<f32>>,
    /// Вершины активной топологии (мировые координаты).
    pub verts: Vec<Vec3>,
    pub topo: NavTopo,
    /// Остров грани (треугольника для v1, полигона для v2).
    pub islands: Vec<u32>,
    pub island_count: u32,
    /// Авторские off-mesh связи; соседство обычных полигонов не меняется.
    pub links: Vec<NavOffMeshLink>,
    /// Ленивый пространственный индекс граней по XZ-ячейкам. В `.genav`
    /// не сериализуется: строится из активной топологии при первом запросе.
    pub face_index: std::sync::OnceLock<std::collections::HashMap<(i32, i32), Vec<u32>>>,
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

    /// Кандидаты граней в XZ-ячейке точки. Построение индекса ленивое;
    /// пустой срез — точка вне bbox всех полигонов, полный перебор не нужен.
    pub fn face_candidates(&self, x: f32, z: f32) -> &[u32] {
        let cs = self.config.cell_size;
        let cx = ((x - self.origin.x) / cs).floor() as i32;
        let cz = ((z - self.origin.z) / cs).floor() as i32;
        let index = self.face_index.get_or_init(|| {
            let mut map: std::collections::HashMap<(i32, i32), Vec<u32>> =
                std::collections::HashMap::new();
            for fi in 0..self.face_count() {
                let mut min = (i32::MAX, i32::MAX);
                let mut max = (i32::MIN, i32::MIN);
                for &v in self.face(fi) {
                    let p = self.verts[v as usize];
                    let x = ((p.x - self.origin.x) / cs).floor() as i32;
                    let z = ((p.z - self.origin.z) / cs).floor() as i32;
                    min = (min.0.min(x), min.1.min(z));
                    max = (max.0.max(x), max.1.max(z));
                }
                for z in min.1..=max.1 {
                    for x in min.0..=max.0 {
                        map.entry((x, z)).or_default().push(fi as u32);
                    }
                }
            }
            map
        });
        index.get(&(cx, cz)).map(Vec::as_slice).unwrap_or(&[])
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
    /// сохранённый полимеш с производными высотами; v3 — полимеш с явными
    /// Y вершин и несколькими спанами на ячейку.
    pub fn from_asset(a: &NavMeshAsset) -> Result<Self, String> {
        let NavMeshAsset::NavMesh {
            version,
            config,
            origin,
            width,
            depth,
            walk,
            floors,
            span_counts,
            poly_verts,
            poly_vert_y,
            polys,
            poly_adj,
            poly_region,
            links,
        } = a;
        if *version > GENAV_VERSION {
            return Err(format!(
                "genav версии {version} не поддержан (макс {GENAV_VERSION})"
            ));
        }
        let cells = (*width * *depth) as usize;
        let mask = unpack_walk(walk, cells)?;
        let walkable = mask.iter().filter(|&&w| w).count();
        let mut grid: Vec<Vec<f32>> = vec![Vec::new(); cells];
        let mut it = floors.iter();
        if span_counts.is_empty() {
            // v1/v2: ровно один пол на проходимую ячейку.
            if floors.len() != walkable {
                return Err(format!("genav: {} высот вместо {}", floors.len(), walkable));
            }
            for (g, &w) in grid.iter_mut().zip(&mask) {
                if w {
                    *g = vec![*it.next().unwrap()];
                }
            }
        } else {
            // v3: список высот ячейки — по `span_counts` в порядке маски.
            if span_counts.len() != walkable {
                return Err(format!(
                    "genav v3: {} счётчиков спанов вместо {walkable}",
                    span_counts.len()
                ));
            }
            let mut sc = span_counts.iter();
            for (g, &w) in grid.iter_mut().zip(&mask) {
                if !w {
                    continue;
                }
                let n = *sc.next().unwrap() as usize;
                if n == 0 {
                    return Err("genav v3: проходимая ячейка без спанов".into());
                }
                if n > floors.len() {
                    return Err("genav v3: счётчик спанов больше всего массива высот".into());
                }
                let mut hs = Vec::with_capacity(n);
                for _ in 0..n {
                    hs.push(
                        *it.next()
                            .ok_or_else(|| "genav v3: высот меньше счётчиков".to_string())?,
                    );
                }
                hs.sort_by(|a, b| a.total_cmp(b));
                *g = hs;
            }
            if it.next().is_some() {
                return Err("genav v3: высот больше счётчиков".into());
            }
        }
        let origin = Vec3::from_array(*origin);
        if *version == 1 {
            return Ok(triangulate(
                *config,
                origin,
                *width,
                *depth,
                top_grid(&grid),
            ));
        }
        // v2/v3: полимеш из файла; соседство хранится — доверяем с валидацией.
        if polys.is_empty() {
            return Err(format!("genav v{version}: пустой полимеш"));
        }
        if polys.len() != poly_adj.len() || polys.len() != poly_region.len() {
            return Err(format!(
                "genav v{version}: полигонов {}, adj {}, регионов {}",
                polys.len(),
                poly_adj.len(),
                poly_region.len()
            ));
        }
        let cs = config.cell_size;
        let single = top_grid(&grid);
        if *version >= 3 && poly_vert_y.len() != poly_verts.len() {
            return Err(format!(
                "genav v3: {} Y вершин вместо {}",
                poly_vert_y.len(),
                poly_verts.len()
            ));
        }
        let mut verts = Vec::with_capacity(poly_verts.len());
        for (i, [x, z]) in poly_verts.iter().enumerate() {
            let y = if *version >= 3 {
                poly_vert_y[i]
            } else {
                // v2: высота — производная из полей сетки у угла.
                let cx = ((*x - origin.x) / cs).round() as i64;
                let cz = ((*z - origin.z) / cs).round() as i64;
                corner_height(
                    &single,
                    *width as usize,
                    *depth as usize,
                    config.max_climb,
                    cx,
                    cz,
                )
                .unwrap_or(origin.y)
            };
            verts.push(Vec3::new(*x, y, *z));
        }
        for (pi, p) in polys.iter().enumerate() {
            if p.len() < 3 {
                return Err(format!("genav v{version}: полигон {pi} вырожден"));
            }
            if poly_adj[pi].len() != p.len() {
                return Err(format!("genav v{version}: adj[{pi}] != числу вершин"));
            }
            for &v in p {
                if v as usize >= verts.len() {
                    return Err(format!("genav v{version}: вершина {v} вне списка"));
                }
            }
        }
        let mut adj = poly_adj.clone();
        if *version < 3 {
            // v2-файлы писались до высотного гейта — пересчитываем.
            gate_adj_by_climb(
                &verts,
                polys,
                &mut adj,
                &single,
                *width as usize,
                *depth as usize,
                origin,
                cs,
                config.max_climb,
            );
        }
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
            links: links.clone(),
            face_index: Default::default(),
        })
    }

    /// Кодирование в ассет .genav (версия — по топологии: v1-данные
    /// перезаписываются как v1 без полимеш-полей).
    pub fn to_asset(&self) -> NavMeshAsset {
        let walk: Vec<bool> = self.floors.iter().map(|f| !f.is_empty()).collect();
        let counts: Vec<u32> = self
            .floors
            .iter()
            .filter(|f| !f.is_empty())
            .map(|f| f.len() as u32)
            .collect();
        let span_counts = if counts.iter().any(|&c| c != 1) {
            counts
        } else {
            Vec::new()
        };
        let mut asset = NavMeshAsset::NavMesh {
            version: GENAV_VERSION,
            config: self.config,
            origin: self.origin.to_array(),
            width: self.width,
            depth: self.depth,
            walk: pack_walk(&walk),
            floors: self.floors.iter().flatten().copied().collect(),
            span_counts,
            poly_verts: Vec::new(),
            poly_vert_y: Vec::new(),
            polys: Vec::new(),
            poly_adj: Vec::new(),
            poly_region: Vec::new(),
            links: Vec::new(),
        };
        match (&mut asset, &self.topo) {
            (
                NavMeshAsset::NavMesh {
                    poly_verts,
                    poly_vert_y,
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
                *poly_vert_y = self.verts.iter().map(|v| v.y).collect();
                *polys = p.clone();
                *poly_adj = adj.clone();
                *poly_region = regions.clone();
            }
            (NavMeshAsset::NavMesh { version, .. }, NavTopo::Tris { .. }) => {
                *version = 1;
            }
        }
        let NavMeshAsset::NavMesh { links, .. } = &mut asset;
        *links = self.links.clone();
        asset
    }

    /// Паспорт запекания (радиус/рост/уклон/…): по нему валидируется
    /// проходимость капсулы агента; публичный accessor без завязки на
    /// BgHost/behavior-ноды.
    pub fn bake_config(&self) -> NavBakeConfig {
        self.config
    }

    pub fn walkable_cells(&self) -> usize {
        self.floors.iter().filter(|f| !f.is_empty()).count()
    }

    /// Площадь проходимой поверхности, м² (все уровни: счёт спанов).
    pub fn area_m2(&self) -> f32 {
        self.floors.iter().map(|f| f.len()).sum::<usize>() as f32
            * self.config.cell_size
            * self.config.cell_size
    }

    /// Высота пола, ближайшая по Y к точке (слой на мосту/под мостом
    /// выбирается по высоте запроса). Ближайшая проходимая ячейка XZ.
    pub fn sample_floor(&self, p: Vec3) -> Option<f32> {
        let cs = self.config.cell_size;
        let cx = ((p.x - self.origin.x) / cs).floor() as i64;
        let cz = ((p.z - self.origin.z) / cs).floor() as i64;
        for r in 0..=8i64 {
            let mut best: Option<f32> = None;
            for dz in -r..=r {
                for dx in -r..=r {
                    if dx.abs().max(dz.abs()) != r {
                        continue;
                    }
                    let (nx, nz) = (cx + dx, cz + dz);
                    if nx >= 0 && nz >= 0 && nx < self.width as i64 && nz < self.depth as i64 {
                        for &f in &self.floors[nz as usize * self.width as usize + nx as usize] {
                            if best.is_none_or(|b| (p.y - f).abs() < (p.y - b).abs()) {
                                best = Some(f);
                            }
                        }
                    }
                }
            }
            if best.is_some() {
                return best;
            }
        }
        None
    }
}

/// Верхний пол колонки (v1-сетка одноуровневая; многослойный `floors`
/// сворачивается к самому высокому проходимому спану).
fn top_grid(grid: &[Vec<f32>]) -> Vec<Option<f32>> {
    grid.iter()
        .map(|hs| hs.iter().copied().reduce(f32::max))
        .collect()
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

/// Высота угла только по клеткам регионов, использующих вершину.
/// Это не даёт полу и рампе одного слоя усреднить друг друга: их контуры
/// могут делить XZ-угол, но climb-связанные регионы разделены по высоте.
fn corner_height_regions(
    grid: &[Option<f32>],
    regions: &super::regions::Regions,
    vertex_regions: &[u32],
    width: usize,
    depth: usize,
    climb: f32,
    x: i64,
    z: i64,
) -> Option<f32> {
    let mut samples: Vec<(f32, f32, f32)> = Vec::new();
    for (cx, cz) in [(x - 1, z - 1), (x, z - 1), (x - 1, z), (x, z)] {
        if cx < 0 || cz < 0 || cx >= width as i64 || cz >= depth as i64 {
            continue;
        }
        let cell = cz as usize * width + cx as usize;
        if vertex_regions.contains(&regions.id[cell]) {
            if let Some(f) = grid[cell] {
                samples.push((cx as f32 + 0.5 - x as f32, cz as f32 + 0.5 - z as f32, f));
            }
        }
    }
    if samples.is_empty() {
        return None;
    }
    // Гладкая рампа — локальная плоскость по центрам клеток. На резком
    // уступе residual велик, и включается прежняя climb-кластеризация.
    if samples.len() >= 3 {
        let n = samples.len() as f32;
        let (mx, mz, my) = samples.iter().fold((0.0, 0.0, 0.0), |acc, &(x, z, h)| {
            (acc.0 + x / n, acc.1 + z / n, acc.2 + h / n)
        });
        let (sxx, szz, sxz, sxy, szy) =
            samples
                .iter()
                .fold((0.0, 0.0, 0.0, 0.0, 0.0), |acc, &(x, z, h)| {
                    let (x, z, h) = (x - mx, z - mz, h - my);
                    (
                        acc.0 + x * x,
                        acc.1 + z * z,
                        acc.2 + x * z,
                        acc.3 + x * h,
                        acc.4 + z * h,
                    )
                });
        let det = sxx * szz - sxz * sxz;
        if det.abs() > 1e-6 {
            let a = (sxy * szz - szy * sxz) / det;
            let b = (szy * sxx - sxy * sxz) / det;
            let fitted = my - a * mx - b * mz;
            let residual = samples.iter().fold(0.0f32, |r, &(x, z, h)| {
                r.max((h - (a * x + b * z + fitted)).abs())
            });
            if residual <= climb * 0.5 + 1e-4 {
                let (min, max) = samples.iter().fold(
                    (f32::INFINITY, f32::NEG_INFINITY),
                    |(min, max), &(_, _, h)| (min.min(h), max.max(h)),
                );
                return Some(fitted.clamp(min, max));
            }
        }
    }
    let mut hs: Vec<f32> = samples.into_iter().map(|(_, _, h)| h).collect();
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

/// Шаги 1–4 Recast: растеризация → слияние спанов → фильтр уступов.
/// Возвращает все проходимые спаны колонок (по возрастанию высоты) —
/// несколько уровней на XZ-ячейку не теряются. Эрозия радиуса — по
/// уровням, после разбиения на слои (см. [`bake`]).
fn build_grid(
    triangles: &[[Vec3; 3]],
    config: &NavBakeConfig,
) -> Result<(Vec<Vec<f32>>, Vec3, u32, u32), String> {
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
    let mut spans: Vec<Vec<f32>> = vec![Vec::new(); cells];
    let ceil_eps = config.cell_height * 0.5;
    for (col, col_spans) in columns.iter_mut().enumerate() {
        if col_spans.is_empty() {
            continue;
        }
        col_spans.sort_by(|a, b| a.bottom.total_cmp(&b.bottom));
        let mut merged: Vec<Span> = Vec::with_capacity(col_spans.len());
        for s in col_spans.drain(..) {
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
        // Пол колонки — ВСЕ проходимые спаны (настил моста не вытесняет
        // проходимый пол под ним: уровни различаются по Y).
        spans[col] = merged
            .iter()
            .filter(|s| s.walkable)
            .map(|s| s.top)
            .collect();
        spans[col].sort_by(|a, b| a.total_cmp(b));
    }

    // 3. Фильтр уступов по спанам: спан жив, только если у него есть
    // сосед по стороне (в соседней колонке) в пределах max_climb.
    // Верх стены/платформы без схода остаётся отрезанным, а нижний пол
    // под мостом не задевается уровнем настила.
    let climb = config.max_climb + ceil_eps;
    let mut ledged: Vec<Vec<f32>> = vec![Vec::new(); cells];
    for z in 0..depth as i64 {
        for x in 0..width as i64 {
            let i = (z as usize) * width as usize + x as usize;
            for &h in &spans[i] {
                let mut connected = false;
                for (dx, dz) in [(1i64, 0i64), (-1, 0), (0, 1), (0, -1)] {
                    let (nx, nz) = (x + dx, z + dz);
                    if nx < 0 || nz < 0 || nx >= width as i64 || nz >= depth as i64 {
                        continue;
                    }
                    let nb = &spans[nz as usize * width as usize + nx as usize];
                    if nb.iter().any(|&g| (g - h).abs() <= climb) {
                        connected = true;
                        break;
                    }
                }
                if connected {
                    ledged[i].push(h);
                }
            }
        }
    }

    Ok((ledged, origin, width, depth))
}

/// Эрозия радиуса агента на маске слоя: BFS от клеток вне слоя.
fn erode_mask(mask: &mut [bool], width: usize, depth: usize, radius: f32, cs: f32) {
    if radius <= 0.0 {
        return;
    }
    let erode_cells = (radius / cs).ceil() as i32;
    let mut dist = vec![i32::MAX; mask.len()];
    let mut queue: std::collections::VecDeque<usize> = std::collections::VecDeque::new();
    for (i, &m) in mask.iter().enumerate() {
        if !m {
            dist[i] = 0;
            queue.push_back(i);
        }
    }
    while let Some(i) = queue.pop_front() {
        if dist[i] >= erode_cells {
            continue;
        }
        let x = (i % width) as i64;
        let z = (i / width) as i64;
        for (dx, dz) in [(1i64, 0i64), (-1, 0), (0, 1), (0, -1)] {
            let (nx, nz) = (x + dx, z + dz);
            if nx < 0 || nz < 0 || nx >= width as i64 || nz >= depth as i64 {
                continue;
            }
            let ni = nz as usize * width + nx as usize;
            if dist[ni] == i32::MAX {
                dist[ni] = dist[i] + 1;
                queue.push_back(ni);
            }
        }
    }
    for (i, d) in dist.iter().enumerate() {
        if *d <= erode_cells && mask[i] {
            mask[i] = false;
        }
    }
}

/// Запекание навмеша из мирового треугольного супа (статическая
/// геометрия сцены, трансформы уже применены). Пайплайн: шаги 1–4
/// (`build_grid`) → разбиение спанов на слои по высоте → эрозия слоя →
/// поле дистанций → watershed-регионы → контуры с RDP → полимеш; слои
/// объединяются в одну топологию. Пустой суп — ошибка.
pub fn bake(triangles: &[[Vec3; 3]], config: &NavBakeConfig) -> Result<NavMeshData, String> {
    let (spans, origin, width, depth) = build_grid(triangles, config)?;
    Ok(layered_mesh(*config, origin, width, depth, spans))
}

/// Запекание с переносом авторских off-mesh связей: перезапекание сетки
/// не должно стирать связи, привязанные пользователем. Связи копируются
/// как есть (формат `.genav` v4 не меняется).
pub fn bake_with_links(
    triangles: &[[Vec3; 3]],
    config: &NavBakeConfig,
    links: &[NavOffMeshLink],
) -> Result<NavMeshData, String> {
    let mut data = bake(triangles, config)?;
    data.links = links.to_vec();
    Ok(data)
}

/// Слой спанов: XZ-маска и высота пола в каждой клетке слоя.
struct SpanLayer {
    mask: Vec<bool>,
    floor: Vec<Option<f32>>,
}

/// Разбиение спанов на слои: соседние спаны с перепадом ≤ climb попадают
/// в один слой, но слой никогда не содержит два пола в одной XZ-клетке.
/// Несвязанные площадки переиспользуют один слой, поэтому стоимость bake
/// растёт с числом перекрытий по высоте, а не с числом островов.
fn partition_layers(spans: &[Vec<f32>], width: usize, depth: usize, climb: f32) -> Vec<SpanLayer> {
    let cells = width * depth;
    let mut offsets: Vec<usize> = Vec::with_capacity(spans.len() + 1);
    offsets.push(0);
    for s in spans {
        offsets.push(offsets.last().unwrap() + s.len());
    }
    let n = *offsets.last().unwrap();
    if n == 0 {
        return Vec::new();
    }
    let mut span_cell = vec![0usize; n];
    for cell in 0..spans.len() {
        for si in 0..spans[cell].len() {
            span_cell[offsets[cell] + si] = cell;
        }
    }

    fn assign(
        layers: &mut Vec<SpanLayer>,
        used: &mut [Vec<usize>],
        layer_of: &mut [usize],
        a: usize,
        cell: usize,
        h: f32,
        layer: usize,
    ) {
        if layer == layers.len() {
            layers.push(SpanLayer {
                mask: vec![false; used.len()],
                floor: vec![None; used.len()],
            });
        }
        layers[layer].mask[cell] = true;
        layers[layer].floor[cell] = Some(h);
        used[cell].push(layer);
        layer_of[a] = layer;
    }

    let mut layers = Vec::new();
    let mut used: Vec<Vec<usize>> = vec![Vec::new(); cells];
    let mut layer_of = vec![usize::MAX; n];
    for root in 0..n {
        if layer_of[root] != usize::MAX {
            continue;
        }
        let root_cell = span_cell[root];
        let layer = (0..=layers.len())
            .find(|layer| !used[root_cell].contains(layer))
            .expect("свободный слой всегда существует");
        let root_h = spans[root_cell][root - offsets[root_cell]];
        assign(
            &mut layers,
            &mut used,
            &mut layer_of,
            root,
            root_cell,
            root_h,
            layer,
        );
        let mut queue = std::collections::VecDeque::from([root]);
        while let Some(a) = queue.pop_front() {
            let cell = span_cell[a];
            let h = spans[cell][a - offsets[cell]];
            let x = (cell % width) as i64;
            let z = (cell / width) as i64;
            for (dx, dz) in [(1i64, 0i64), (-1, 0), (0, 1), (0, -1)] {
                let (nx, nz) = (x + dx, z + dz);
                if nx < 0 || nz < 0 || nx >= width as i64 || nz >= depth as i64 {
                    continue;
                }
                let nb = nz as usize * width + nx as usize;
                for (sj, &g) in spans[nb].iter().enumerate() {
                    if (h - g).abs() > climb {
                        continue;
                    }
                    let b = offsets[nb] + sj;
                    if layer_of[b] != usize::MAX || used[nb].contains(&layer) {
                        continue;
                    }
                    assign(&mut layers, &mut used, &mut layer_of, b, nb, g, layer);
                    queue.push_back(b);
                }
            }
        }
    }
    layers
}

/// Полимеш одного слоя (шаги 5–8) с высотами вершин из полей слоя.
struct LayerMesh {
    verts: Vec<Vec3>,
    polys: Vec<Vec<u32>>,
    adj: Vec<Vec<u32>>,
    regions: Vec<u32>,
    region_count: u32,
}

fn polymesh_from_layer(
    config: &NavBakeConfig,
    origin: Vec3,
    w: usize,
    d: usize,
    walk: &[bool],
    floors: &[Option<f32>],
) -> Option<LayerMesh> {
    let dist = distance_field(walk, w, d);
    let regs = build_regions(
        walk,
        &dist,
        w,
        d,
        config.region_min_area,
        floors,
        config.max_climb,
    );
    if regs.count == 0 {
        return None;
    }
    let loops = trace_contours_with_floors(&regs, walk, w, d, config.simplify_error, Some(floors));
    let mesh = build_polymesh(&loops);
    if mesh.polys.is_empty() {
        return None;
    }
    let cs = config.cell_size;
    let mut vertex_regions: Vec<Vec<u32>> = vec![Vec::new(); mesh.verts.len()];
    for (pi, poly) in mesh.polys.iter().enumerate() {
        for &v in poly {
            let regions = &mut vertex_regions[v as usize];
            if !regions.contains(&mesh.regions[pi]) {
                regions.push(mesh.regions[pi]);
            }
        }
    }
    let verts: Vec<Vec3> = mesh
        .verts
        .iter()
        .enumerate()
        .map(|(vi, &(cx, cz))| {
            let h = corner_height_regions(
                floors,
                &regs,
                &vertex_regions[vi],
                w,
                d,
                config.max_climb,
                cx as i64,
                cz as i64,
            )
            .or_else(|| corner_height(floors, w, d, config.max_climb, cx as i64, cz as i64))
            .unwrap_or(origin.y);
            Vec3::new(origin.x + cx as f32 * cs, h, origin.z + cz as f32 * cs)
        })
        .collect();
    // Гейт соседства по высоте внутри слоя (порталы через уступ).
    let mut adj = mesh.adj;
    gate_adj_by_climb(
        &verts,
        &mesh.polys,
        &mut adj,
        floors,
        w,
        d,
        origin,
        cs,
        config.max_climb,
    );
    Some(LayerMesh {
        verts,
        polys: mesh.polys,
        adj,
        regions: mesh.regions,
        region_count: regs.count,
    })
}

/// Сборка многоуровневой сетки: слои → эрозия → полимеш слоя → слияние
/// топологии (индексы вершин/граней/регионов со сдвигами) → острова.
fn layered_mesh(
    config: NavBakeConfig,
    origin: Vec3,
    width: u32,
    depth: u32,
    spans: Vec<Vec<f32>>,
) -> NavMeshData {
    let w = width as usize;
    let d = depth as usize;
    let cells = w * d;
    let layers = partition_layers(&spans, w, d, config.max_climb);
    let mut kept: Vec<Vec<f32>> = vec![Vec::new(); cells];
    let mut verts: Vec<Vec3> = Vec::new();
    let mut polys: Vec<Vec<u32>> = Vec::new();
    let mut adj: Vec<Vec<u32>> = Vec::new();
    let mut regions: Vec<u32> = Vec::new();
    let mut layer_grids: Vec<Vec<Option<f32>>> = Vec::new();
    let mut face_layers: Vec<usize> = Vec::new();
    let mut region_offset = 0u32;
    for mut layer in layers {
        erode_mask(&mut layer.mask, w, d, config.radius, config.cell_size);
        if !layer.mask.iter().any(|&m| m) {
            continue;
        }
        let walk = layer.mask.clone();
        let floors: Vec<Option<f32>> = layer
            .mask
            .iter()
            .zip(&layer.floor)
            .map(|(&m, &f)| if m { f } else { None })
            .collect();
        for (i, &m) in layer.mask.iter().enumerate() {
            if m {
                if let Some(f) = layer.floor[i] {
                    kept[i].push(f);
                }
            }
        }
        let Some(lm) = polymesh_from_layer(&config, origin, w, d, &walk, &floors) else {
            continue;
        };
        let layer_index = layer_grids.len();
        layer_grids.push(layer.floor.clone());
        face_layers.extend(std::iter::repeat(layer_index).take(lm.polys.len()));
        let vert_off = verts.len() as u32;
        let face_off = polys.len() as u32;
        verts.extend(lm.verts);
        polys.extend(
            lm.polys
                .into_iter()
                .map(|p| p.into_iter().map(|v| v + vert_off).collect()),
        );
        adj.extend(lm.adj.into_iter().map(|row| {
            row.into_iter()
                .map(|a| if a == u32::MAX { a } else { a + face_off })
                .collect()
        }));
        regions.extend(lm.regions.into_iter().map(|r| r + region_offset));
        region_offset += lm.region_count;
    }
    for hs in &mut kept {
        hs.sort_by(|a, b| a.total_cmp(b));
    }
    stitch_layer_portals(
        &verts,
        &polys,
        &mut adj,
        config.max_climb,
        config.cell_height,
        origin,
        config.cell_size,
        w,
        &layer_grids,
        &face_layers,
    );
    let (islands, island_count) = build_islands(&polys, &adj);
    NavMeshData {
        config,
        origin,
        width,
        depth,
        floors: kept,
        verts,
        topo: NavTopo::Polys {
            polys,
            adj,
            regions,
        },
        islands,
        island_count,
        links: Vec::new(),
        face_index: Default::default(),
    }
}

/// Сшивка порталов между слоями: ближайшие параллельные рёбра соединяются,
/// если оба их конца различаются не больше climb по XZ и Y. Допуск по XZ
/// нужен после независимой эрозии слоёв: границы рампы и настила могут не
/// совпадать, хотя капсула способна пройти между ними.
#[allow(clippy::too_many_arguments)]
fn stitch_layer_portals(
    verts: &[Vec3],
    polys: &[Vec<u32>],
    adj: &mut [Vec<u32>],
    climb: f32,
    cell_height: f32,
    origin: Vec3,
    cs: f32,
    width: usize,
    layer_grids: &[Vec<Option<f32>>],
    face_layers: &[usize],
) {
    type Bin = (i64, i64);
    type Boundary = (usize, usize, u32, u32);
    let raw_y = |fi: usize, v: Vec3| -> f32 {
        let grid = &layer_grids[face_layers[fi]];
        let cx = ((v.x - origin.x) / cs).round() as i64;
        let cz = ((v.z - origin.z) / cs).round() as i64;
        let mut best: Option<(f32, f32)> = None;
        let depth = grid.len() / width;
        for (x, z) in [(cx - 1, cz - 1), (cx, cz - 1), (cx - 1, cz), (cx, cz)] {
            if x < 0 || z < 0 || x >= width as i64 || z >= depth as i64 {
                continue;
            }
            let Some(h) = grid[z as usize * width + x as usize] else {
                continue;
            };
            let center = Vec3::new(
                origin.x + (x as f32 + 0.5) * cs,
                h,
                origin.z + (z as f32 + 0.5) * cs,
            );
            let dist = (center - v).length_squared();
            if best.is_none_or(|(bd, _)| dist < bd) {
                best = Some((dist, h));
            }
        }
        best.map(|(_, h)| h).unwrap_or(v.y)
    };
    let reach = climb.max(0.1);
    let bin = |p: Vec3| -> Bin { ((p.x / reach).floor() as i64, (p.z / reach).floor() as i64) };
    let mut bins: std::collections::HashMap<Bin, Vec<Boundary>> = std::collections::HashMap::new();
    for (fi, poly) in polys.iter().enumerate() {
        for ei in 0..poly.len() {
            let (a, b) = (poly[ei], poly[(ei + 1) % poly.len()]);
            let mid = (verts[a as usize] + verts[b as usize]) * 0.5;
            bins.entry(bin(mid)).or_default().push((fi, ei, a, b));
        }
    }
    for fi in 0..polys.len() {
        for ei in 0..polys[fi].len() {
            if adj[fi][ei] != u32::MAX {
                continue;
            }
            let (a, b) = (polys[fi][ei], polys[fi][(ei + 1) % polys[fi].len()]);
            let (va, vb) = (verts[a as usize], verts[b as usize]);
            let dir = (vb - va).normalize_or_zero();
            if dir.length_squared() < 0.5 {
                continue;
            }
            let mut best: Option<(f32, usize, usize)> = None;
            let mid = (va + vb) * 0.5;
            let raw_mid = raw_y(fi, mid);
            for p in [mid] {
                let (bx, bz) = bin(p);
                for dz in -1..=1 {
                    for dx in -1..=1 {
                        let Some(candidates) = bins.get(&(bx + dx, bz + dz)) else {
                            continue;
                        };
                        for &(of, oe, ca, cb) in candidates {
                            if of == fi
                                || (adj[of][oe] != u32::MAX && face_layers[of] == face_layers[fi])
                            {
                                continue;
                            }
                            let (vc, vd) = (verts[ca as usize], verts[cb as usize]);
                            let other_mid = (vc + vd) * 0.5;
                            let raw_other = raw_y(of, other_mid);
                            let other_dir = (vd - vc).normalize_or_zero();
                            if dir.dot(other_dir).abs() < 0.999 {
                                continue;
                            }
                            let horizontal =
                                (mid.x - other_mid.x).abs().max((mid.z - other_mid.z).abs());
                            let vertical = (raw_mid - raw_other).abs();
                            let delta = horizontal + vertical;
                            if horizontal <= climb + 1e-4
                                && vertical <= climb + cell_height + 1e-4
                                && best.is_none_or(|(best_delta, _, _)| delta < best_delta)
                            {
                                best = Some((delta, of, oe));
                            }
                        }
                    }
                }
            }
            if let Some((_, of, oe)) = best {
                let old = adj[of][oe];
                if old != u32::MAX {
                    let (a, b) = (polys[of][oe], polys[of][(oe + 1) % polys[of].len()]);
                    let old_poly = &polys[old as usize];
                    for oe2 in 0..old_poly.len() {
                        if old_poly[oe2] == b && old_poly[(oe2 + 1) % old_poly.len()] == a {
                            adj[old as usize][oe2] = u32::MAX;
                            break;
                        }
                    }
                }
                adj[fi][ei] = of as u32;
                adj[of][oe] = fi as u32;
            }
        }
    }
}

/// v1-запекание (тесты паритета): те же шаги 1–4, но финал — сырой
/// `triangulate` этапа A (одноуровневая сетка — верхний спан колонки).
#[cfg(test)]
pub(crate) fn bake_v1(
    triangles: &[[Vec3; 3]],
    config: &NavBakeConfig,
) -> Result<NavMeshData, String> {
    let (spans, origin, width, depth) = build_grid(triangles, config)?;
    let mut grid = top_grid(&spans);
    erode_cells(
        &mut grid,
        width as usize,
        depth as usize,
        config.radius,
        config.cell_size,
    );
    Ok(triangulate(*config, origin, width, depth, grid))
}

/// Эрозия радиуса агента на одноуровневой сетке (v1-паритет).
#[cfg(test)]
fn erode_cells(grid: &mut [Option<f32>], width: usize, depth: usize, radius: f32, cs: f32) {
    if radius <= 0.0 {
        return;
    }
    let erode_cells = (radius / cs).ceil() as i32;
    let mut dist = vec![i32::MAX; grid.len()];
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
        let x = (i % width) as i64;
        let z = (i / width) as i64;
        for (dx, dz) in [(1i64, 0i64), (-1, 0), (0, 1), (0, -1)] {
            let (nx, nz) = (x + dx, z + dz);
            if nx < 0 || nz < 0 || nx >= width as i64 || nz >= depth as i64 {
                continue;
            }
            let ni = nz as usize * width + nx as usize;
            if dist[ni] == i32::MAX {
                dist[ni] = dist[i] + 1;
                queue.push_back(ni);
            }
        }
    }
    for (i, d) in dist.iter().enumerate() {
        if *d <= erode_cells {
            grid[i] = None;
        }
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
        floors: grid
            .into_iter()
            .map(|f| f.map(|h| vec![h]).unwrap_or_default())
            .collect(),
        verts,
        topo: NavTopo::Tris { tris, adj },
        islands,
        island_count,
        links: Vec::new(),
        face_index: Default::default(),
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
            nav.floors[cz * nav.width as usize + cx].is_empty(),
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
        assert!(text.contains("version: 4"), "запись v4: {text}");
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
    fn bridge_keeps_lower_floor_and_paths_on_both_levels() {
        // Пол 20×20 + настил моста 16×4 на высоте 3 (z 8..12): нижний
        // проходимый спан под мостом не теряется.
        let mut tris = floor_quad(0.0, 0.0, 20.0, 20.0, 0.0);
        tris.extend(floor_quad(2.0, 8.0, 18.0, 12.0, 3.0));
        let nav = bake(&tris, &NavBakeConfig::default()).unwrap();
        let cs = nav.config.cell_size;
        let cell = |x: f32, z: f32| -> &Vec<f32> {
            let cx = ((x - nav.origin.x) / cs).floor() as usize;
            let cz = ((z - nav.origin.z) / cs).floor() as usize;
            &nav.floors[cz * nav.width as usize + cx]
        };
        let under = cell(10.0, 10.0);
        assert_eq!(under.len(), 2, "пол+настил в колонке: {under:?}");
        assert!(
            under[0].abs() < 0.05 && (under[1] - 3.0).abs() < 0.05,
            "уровни пола/моста: {under:?}"
        );
        assert_eq!(nav.island_count, 2, "пол и настил — разные острова");
        // sample_floor выбирает слой по Y.
        assert!(nav.sample_floor(Vec3::new(10.0, 0.0, 10.0)).unwrap().abs() < 0.05);
        assert!((nav.sample_floor(Vec3::new(10.0, 3.0, 10.0)).unwrap() - 3.0).abs() < 0.05);
        // Путь по низу не поднимается на настил.
        let ground = super::super::path::find_path(
            &nav,
            Vec3::new(2.0, 0.0, 2.0),
            Vec3::new(18.0, 0.0, 18.0),
        )
        .unwrap();
        assert!(
            ground.iter().all(|p| p.y.abs() < 0.3),
            "нижний путь: {ground:?}"
        );
        // Путь по настилу остаётся на высоте моста.
        let deck = super::super::path::find_path(
            &nav,
            Vec3::new(3.0, 3.0, 10.0),
            Vec3::new(17.0, 3.0, 10.0),
        )
        .unwrap();
        assert!(deck.iter().all(|p| p.y > 2.5), "путь по настилу: {deck:?}");
        // Цель на другом уровне по Y выбирает другой слой — пути нет.
        assert!(super::super::path::find_path(
            &nav,
            Vec3::new(2.0, 0.0, 2.0),
            Vec3::new(10.0, 3.0, 10.0)
        )
        .is_none());
        assert!(super::super::path::find_path(
            &nav,
            Vec3::new(3.0, 3.0, 10.0),
            Vec3::new(10.0, 0.0, 10.0)
        )
        .is_none());
    }

    #[test]
    fn ramp_connected_bridge_preserves_both_levels_and_links_them() {
        let mut tris = floor_quad(0.0, 0.0, 20.0, 20.0, 0.0);
        // Рампа x=2..6 поднимается 0→3 м, дальше настил x=6..18.
        tris.extend([
            [
                Vec3::new(2.0, 0.0, 8.0),
                Vec3::new(2.0, 0.0, 12.0),
                Vec3::new(6.0, 3.0, 12.0),
            ],
            [
                Vec3::new(2.0, 0.0, 8.0),
                Vec3::new(6.0, 3.0, 12.0),
                Vec3::new(6.0, 3.0, 8.0),
            ],
        ]);
        tris.extend(floor_quad(6.0, 8.0, 18.0, 12.0, 3.0));
        let nav = bake(&tris, &NavBakeConfig::default()).unwrap();
        let cs = nav.config.cell_size;
        let cx = ((10.0 - nav.origin.x) / cs).floor() as usize;
        let cz = ((10.0 - nav.origin.z) / cs).floor() as usize;
        let under = &nav.floors[cz * nav.width as usize + cx];
        assert_eq!(under.len(), 2, "нижний этаж не потерян: {under:?}");
        assert_eq!(nav.island_count, 1, "рампа соединяет пол и настил");

        let ground = super::super::path::find_path(
            &nav,
            Vec3::new(8.0, 0.0, 10.0),
            Vec3::new(16.0, 0.0, 16.0),
        )
        .expect("путь под настилом");
        assert!(ground.iter().all(|p| p.y.abs() < 0.4), "{ground:?}");
        let deck = super::super::path::find_path(
            &nav,
            Vec3::new(1.0, 0.0, 4.0),
            Vec3::new(16.0, 3.0, 10.0),
        )
        .expect("путь по рампе на настил");
        assert!(deck.iter().any(|p| p.y > 2.5), "{deck:?}");
    }

    #[test]
    fn genav_rejects_absurd_span_count_without_huge_allocation() {
        let mut tris = floor_quad(0.0, 0.0, 4.0, 4.0, 0.0);
        tris.extend(floor_quad(1.0, 1.0, 3.0, 3.0, 2.0));
        let nav = bake(&tris, &NavBakeConfig::default()).unwrap();
        let mut asset = nav.to_asset();
        let NavMeshAsset::NavMesh { span_counts, .. } = &mut asset;
        span_counts[0] = u32::MAX;
        let err = NavMeshData::from_asset(&asset).expect_err("битый счётчик отклонён");
        assert!(err.contains("счётчик"), "{err}");
    }

    #[test]
    fn bake_with_links_survives_rebake_and_round_trip() {
        let tris = floor_quad(0.0, 0.0, 10.0, 10.0, 0.0);
        let cfg = NavBakeConfig::default();
        let link = NavOffMeshLink {
            start: [1.0, 0.0, 1.0],
            end: [9.0, 0.0, 9.0],
            cost: 2.0,
            bidirectional: true,
        };
        let nav = bake_with_links(&tris, &cfg, &[link]).unwrap();
        assert_eq!(nav.links, vec![link], "связи перенесены в новую сетку");
        let text = nav.to_asset().to_genav_string().unwrap();
        let loaded =
            NavMeshData::from_asset(&NavMeshAsset::from_genav_str(&text).unwrap()).unwrap();
        assert_eq!(loaded.links, vec![link], "round-trip сохраняет связи");
        // Повторное запекание с текущими связями их не стирает.
        let rebaked = bake_with_links(&tris, &cfg, &loaded.links).unwrap();
        assert_eq!(rebaked.links, vec![link], "перезапекание не теряет связи");
    }

    #[test]
    fn multi_level_asset_round_trip() {
        let mut tris = floor_quad(0.0, 0.0, 20.0, 20.0, 0.0);
        tris.extend(floor_quad(2.0, 8.0, 18.0, 12.0, 3.0));
        let nav = bake(&tris, &NavBakeConfig::default()).unwrap();
        let text = nav.to_asset().to_genav_string().unwrap();
        assert!(text.contains("version: 4"), "{text}");
        assert!(text.contains("span_counts"), "счётчики спанов: {text}");
        assert!(text.contains("poly_vert_y"), "явные Y вершин: {text}");
        let nav2 = NavMeshData::from_asset(&NavMeshAsset::from_genav_str(&text).unwrap()).unwrap();
        assert_eq!(nav.floors, nav2.floors);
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
    }

    #[test]
    fn v2_asset_loads_and_upgrades_to_v4() {
        let mut tris = floor_quad(0.0, 0.0, 8.0, 6.0, 0.0);
        tris.extend(box_tris(4.0, 3.0, 0.5, 0.5, 1.5, 0.0));
        let nav = bake(&tris, &NavBakeConfig::default()).unwrap();
        let mut asset = nav.to_asset();
        // Старый v2-файл: без многоуровневых полей.
        if let NavMeshAsset::NavMesh {
            version,
            span_counts,
            poly_vert_y,
            ..
        } = &mut asset
        {
            *version = 2;
            span_counts.clear();
            poly_vert_y.clear();
        }
        let text = asset.to_genav_string().unwrap();
        assert!(text.contains("version: 2"), "{text}");
        assert!(!text.contains("poly_vert_y"), "{text}");
        let nav2 = NavMeshData::from_asset(&NavMeshAsset::from_genav_str(&text).unwrap()).unwrap();
        assert_eq!(nav2.face_count(), nav.face_count());
        assert!(nav2.floors.iter().all(|f| f.len() <= 1), "v2 — один спан");
        assert!(
            super::super::path::find_path(
                &nav2,
                Vec3::new(1.0, 0.0, 1.0),
                Vec3::new(7.0, 0.0, 5.0)
            )
            .is_some(),
            "путь по загруженной v2-сетке"
        );
        // Пересохранение — v3, читается обратно без потерь топологии.
        let up = nav2.to_asset().to_genav_string().unwrap();
        assert!(up.contains("version: 4"), "{up}");
        let nav3 = NavMeshData::from_asset(&NavMeshAsset::from_genav_str(&up).unwrap()).unwrap();
        assert_eq!(nav3.face_count(), nav2.face_count());
        assert_eq!(nav3.islands, nav2.islands);
    }

    #[test]
    fn empty_triangles_error() {
        assert!(bake(&[], &NavBakeConfig::default()).is_err());
    }
}
