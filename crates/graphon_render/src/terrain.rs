//! Тайловый меш-терраин: нарезка глобальной heightmap на `.gem`-тайлы.
//!
//! Терраин — набор квадратных тайлов-`.gem`, расставленных дочерними
//! меш-узлами сцены (см. план «меш-терраин»). Рендер-ядро тайлы не
//! отличает от обычных мешей: LOD-уровни — блоки LODS/LODV/LODI внутри
//! одного файла, куллинг/GI/тени/физика достаются существующим пайплайном.
//!
//! Два инварианта конструкции, без которых тайловый терраин рассыпается:
//!
//! 1. **Стыки.** Крайние вершины соседних тайлов сэмплятся из ОДНОЙ
//!    глобальной [`HeightGrid`] в ОДНИХ мировых точках — совпадение краёв
//!    гарантировано координатами, а не стыковочной логикой.
//! 2. **Нормали.** Считаются центральными разностями по глобальной сетке
//!    (не по вершинам тайла и не по декимированному уровню) — на швах и
//!    на переключениях LOD нормали непрерывны, свет не рвётся.
//!
//! Щели между соседями на РАЗНЫХ LOD-уровнях закрывают юбки (skirts):
//! кольцо продублированных краевых вершин, опущенных вертикально вниз.
//! Склейка краёв (stitching) не делается — юбка проще и не зависит от
//! комбинации уровней соседей.

use std::path::Path;

use crate::gem::{self, GemLodSource};
use crate::mesh::{CpuMesh, MeshLod, MAX_MESH_LODS, VERTEX_COLOR_WHITE};

/// Глобальная heightmap: равномерная сетка высот в мировых координатах.
/// Единицы — метры; система координат сцены (Y вверх).
#[derive(Clone, Debug)]
pub struct HeightGrid {
    /// Число сэмплов по X.
    pub nx: usize,
    /// Число сэмплов по Z.
    pub nz: usize,
    /// Мировые координаты сэмпла (0, 0) — угол сетки с минимальными x/z.
    pub min: [f32; 2],
    /// Шаг между сэмплами, м.
    pub step: f32,
    /// Высоты row-major: `heights[iz * nx + ix]`.
    pub heights: Vec<f32>,
}

impl HeightGrid {
    /// Сетка из готовых высот (загрузка PNG/EXR, генерация шумом — снаружи).
    pub fn new(
        nx: usize,
        nz: usize,
        min: [f32; 2],
        step: f32,
        heights: Vec<f32>,
    ) -> Result<Self, String> {
        if nx < 2 || nz < 2 {
            return Err(format!(
                "terrain: сетка высот {nx}×{nz} — минимум 2×2 сэмпла"
            ));
        }
        if !step.is_finite() || step <= 0.0 {
            return Err(format!(
                "terrain: шаг сетки {step} — должен быть положительным"
            ));
        }
        if heights.len() != nx * nz {
            return Err(format!(
                "terrain: {} высот не бьётся с сеткой {nx}×{nz}",
                heights.len()
            ));
        }
        Ok(Self {
            nx,
            nz,
            min,
            step,
            heights,
        })
    }

    /// Мировые координаты противоположного угла (максимальные x/z).
    pub fn max_corner(&self) -> [f32; 2] {
        [
            self.min[0] + (self.nx - 1) as f32 * self.step,
            self.min[1] + (self.nz - 1) as f32 * self.step,
        ]
    }

    fn clamped_coords(&self, x: f32, z: f32) -> (f32, f32) {
        let gx = ((x - self.min[0]) / self.step).clamp(0.0, (self.nx - 1) as f32);
        let gz = ((z - self.min[1]) / self.step).clamp(0.0, (self.nz - 1) as f32);
        (gx, gz)
    }

    /// Высота в мировой точке: билинейная интерполяция, края сетки клампятся
    /// (тайл, частично выходящий за сетку, продолжается крайними высотами).
    pub fn height(&self, x: f32, z: f32) -> f32 {
        let (gx, gz) = self.clamped_coords(x, z);
        let x0 = gx as usize;
        let z0 = gz as usize;
        let x1 = (x0 + 1).min(self.nx - 1);
        let z1 = (z0 + 1).min(self.nz - 1);
        let fx = gx - x0 as f32;
        let fz = gz - z0 as f32;
        let h00 = self.heights[z0 * self.nx + x0];
        let h10 = self.heights[z0 * self.nx + x1];
        let h01 = self.heights[z1 * self.nx + x0];
        let h11 = self.heights[z1 * self.nx + x1];
        h00 * (1.0 - fx) * (1.0 - fz)
            + h10 * fx * (1.0 - fz)
            + h01 * (1.0 - fx) * fz
            + h11 * fx * fz
    }

    /// Нормаль поверхности в мировой точке: центральные разности по
    /// глобальной сетке — непрерывны между тайлами и между LOD-уровнями.
    pub fn normal(&self, x: f32, z: f32) -> [f32; 3] {
        let dx =
            (self.height(x + self.step, z) - self.height(x - self.step, z)) / (2.0 * self.step);
        let dz =
            (self.height(x, z + self.step) - self.height(x, z - self.step)) / (2.0 * self.step);
        let n = [-dx, 1.0, -dz];
        let len = n[0].hypot(n[1]).hypot(n[2]);
        [n[0] / len, n[1] / len, n[2] / len]
    }
}

/// Описание одного тайла для нарезки.
#[derive(Clone, Debug)]
pub struct TileDesc {
    /// Имя тайла (в .gem уходит как имя меша).
    pub name: String,
    /// Мировой угол тайла с минимальными x/z.
    pub origin: [f32; 2],
    /// Размер тайла в метрах (сторона квадрата).
    pub size: f32,
    /// Число вершин на ребро LOD0. Нечётное; (res − 1) делится на
    /// 2^(lod_levels − 1): декимация ровно в 2× (129 → 65 → 33 → 17).
    pub res: usize,
    /// Глубина юбки по периметру, м; 0 — без юбок (щели на разноуровневых
    /// соседях закрывать нечем — в проде всегда > 0).
    pub skirt: f32,
    /// Мировых метров в единице UV (макро-тайлинг текстур).
    pub uv_scale: f32,
    /// Число LOD-уровней (1..=MAX_MESH_LODS): уровень 0 + декимированные.
    pub lod_levels: usize,
}

/// Готовый тайл: LOD0 + декимированные уровни (каждый с юбкой).
#[derive(Clone, Debug)]
pub struct TerrainTile {
    pub name: String,
    pub cpu: CpuMesh,
    pub lods: Vec<CpuMesh>,
}

/// Нарезает один тайл из глобальной сетки высот.
pub fn build_tile(grid: &HeightGrid, desc: &TileDesc) -> Result<TerrainTile, String> {
    validate_desc(desc)?;
    let mut lods = Vec::with_capacity(desc.lod_levels - 1);
    for level in 1..desc.lod_levels {
        lods.push(build_level(grid, desc, level));
    }
    Ok(TerrainTile {
        name: desc.name.clone(),
        cpu: build_level(grid, desc, 0),
        lods,
    })
}

/// Пишет тайл в `.gem`: LOD0 в шапке, уровни 1..n блоками LODS/LODV/LODI,
/// TriBvh запекается писателем (GI-прокси и raycast берут его оттуда).
pub fn write_tile_gem(path: &Path, tile: &TerrainTile) -> Result<(), String> {
    let lods: Vec<GemLodSource> = tile
        .lods
        .iter()
        .map(|cpu| GemLodSource { cpu, surfaces: &[] })
        .collect();
    gem::write_mesh_full(path, &tile.name, &tile.cpu, &[], &lods, None, None, &[])
}

fn validate_desc(desc: &TileDesc) -> Result<(), String> {
    if !(1..=MAX_MESH_LODS).contains(&desc.lod_levels) {
        return Err(format!(
            "terrain: {} LOD-уровней — кап {}",
            desc.lod_levels, MAX_MESH_LODS
        ));
    }
    if desc.res < 3 || desc.res % 2 == 0 {
        return Err(format!("terrain: res {} — нечётное ≥ 3", desc.res));
    }
    let div = 1usize << (desc.lod_levels - 1);
    if (desc.res - 1) % div != 0 {
        return Err(format!(
            "terrain: res {} не делится на {div} для {} уровней",
            desc.res, desc.lod_levels
        ));
    }
    if !desc.size.is_finite() || desc.size <= 0.0 {
        return Err(format!(
            "terrain: размер тайла {} — положительное число",
            desc.size
        ));
    }
    if desc.skirt < 0.0 || !desc.skirt.is_finite() {
        return Err(format!(
            "terrain: юбка {} — неотрицательное число",
            desc.skirt
        ));
    }
    if !desc.uv_scale.is_finite() || desc.uv_scale <= 0.0 {
        return Err(format!(
            "terrain: uv_scale {} — положительное число",
            desc.uv_scale
        ));
    }
    Ok(())
}

/// Строит один уровень тайла: декимированная сетка (шаг 2^level) + юбка.
/// Вершина (ix, iz) уровня level совпадает с вершиной (ix·2^level, iz·2^level)
/// LOD0 — края грубых уровней подмножество краёв детальных (тест ниже).
fn build_level(grid: &HeightGrid, desc: &TileDesc, level: usize) -> CpuMesh {
    // Скобки обязательны: приоритет >> выше минуса («res − (1>>k)»).
    let res = ((desc.res - 1) >> level) + 1;
    let cell = desc.size / (res - 1) as f32;
    let mut vertices = Vec::with_capacity(res * res);
    for iz in 0..res {
        for ix in 0..res {
            vertices.push(make_vert(grid, desc, ix, iz, cell));
        }
    }
    let mut indices = Vec::with_capacity((res - 1) * (res - 1) * 6);
    for iz in 0..res - 1 {
        for ix in 0..res - 1 {
            let v00 = (iz * res + ix) as u32;
            let v10 = v00 + 1;
            let v01 = v00 + res as u32;
            let v11 = v01 + 1;
            // Оба треугольника CCW снаружи (+Y): проверено кросс-произведениями.
            indices.extend_from_slice(&[v00, v11, v10, v00, v01, v11]);
        }
    }
    if desc.skirt > 0.0 {
        add_skirt(&mut vertices, &mut indices, res, desc.skirt);
    }
    CpuMesh { vertices, indices }
}

/// Вершина сетки уровня: позиция в ЛОКАЛЕ тайла (origin узла сцены ставит
/// тайл в мир), высота/нормаль — из глобальной сетки в мировой точке,
/// UV — мировые (x, z)·uv_scale: макро-тайлинг текстур не зависит от границ
/// тайлов. Тангент — ортонормализованный +X (трансформ тайла — перенос,
/// вращений нет, +X локали совпадает с мировым), w = +1 (UV не зеркалены).
fn make_vert(grid: &HeightGrid, desc: &TileDesc, ix: usize, iz: usize, cell: f32) -> [f32; 16] {
    let local_x = ix as f32 * cell;
    let local_z = iz as f32 * cell;
    let wx = desc.origin[0] + local_x;
    let wz = desc.origin[1] + local_z;
    let h = grid.height(wx, wz);
    let n = grid.normal(wx, wz);
    let mut t = [1.0, 0.0, 0.0];
    let d = t[0] * n[0] + t[1] * n[1] + t[2] * n[2];
    t = [t[0] - n[0] * d, t[1] - n[1] * d, t[2] - n[2] * d];
    let len = t[0].hypot(t[1]).hypot(t[2]);
    let t = if len > 1e-12 {
        [t[0] / len, t[1] / len, t[2] / len]
    } else {
        [1.0, 0.0, 0.0]
    };
    [
        local_x,
        h,
        local_z,
        n[0],
        n[1],
        n[2],
        wx * desc.uv_scale,
        wz * desc.uv_scale,
        t[0],
        t[1],
        t[2],
        1.0,
        VERTEX_COLOR_WHITE[0],
        VERTEX_COLOR_WHITE[1],
        VERTEX_COLOR_WHITE[2],
        VERTEX_COLOR_WHITE[3],
    ]
}

/// Юбка по периметру уровня: кольцо дубликатов краевых вершин, опущенных
/// вертикально на depth. Закрывает щели между соседними тайлами на разных
/// LOD-уровнях (край грубого уровня — разреженнее края детального).
fn add_skirt(vertices: &mut Vec<[f32; 16]>, indices: &mut Vec<u32>, res: usize, depth: f32) {
    // Замкнутый обход краёв по часовой (вид сверху): юг (z=0, x↑, без SE),
    // восток (x=max, z↑, SE включён, NE — нет), север (z=max, x↓, NE включён,
    // NW — нет), запад (x=0, z↓, без обоих углов). Каждый угол — ровно раз,
    // длина 4·(res−1) — периметр сетки; дубли ломали бы юбку (нулевые квады).
    let mut boundary = Vec::with_capacity((res - 1) * 4);
    for ix in 0..res - 1 {
        boundary.push(ix); // юг
    }
    for iz in 0..res - 1 {
        boundary.push(iz * res + (res - 1)); // восток
    }
    for ix in (0..res).rev() {
        boundary.push((res - 1) * res + ix); // север
    }
    for iz in (1..res - 1).rev() {
        boundary.push(iz * res); // запад
    }
    let skirt_start = vertices.len() as u32;
    for &b in &boundary {
        let mut v = vertices[b];
        v[1] -= depth;
        vertices.push(v);
    }
    let n = boundary.len();
    for i in 0..n {
        let j = (i + 1) % n;
        let b0 = boundary[i] as u32;
        let b1 = boundary[j] as u32;
        let s0 = skirt_start + i as u32;
        let s1 = skirt_start + j as u32;
        // Наружу (проверено кросс-произведениями для всех четырёх сторон).
        indices.extend_from_slice(&[b0, s1, s0, b0, b1, s1]);
    }
}

/// LOD-уровни тайла как [`MeshLod`] (то же представление, что у рантайм-
/// библиотеки) — удобно для тестов и внешних сборщиков.
pub fn tile_lod_meshes(tile: &TerrainTile) -> Vec<MeshLod> {
    tile.lods
        .iter()
        .enumerate()
        .map(|(k, cpu)| MeshLod {
            name: format!("{}_lod{}", tile.name, k + 1),
            cpu: cpu.clone(),
            surfaces: Vec::new(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Мировая позиция вершины (для проверки стыков).
    fn vert_world_pos(v: &[f32; 16], origin: [f32; 2]) -> [f32; 3] {
        [v[0] + origin[0], v[1], v[2] + origin[1]]
    }

    /// Ключ позиции (округление до микрометра: float-шум не мешает сравнению).
    fn pos_key(p: [f32; 3]) -> (i64, i64, i64) {
        fn r(v: f32) -> i64 {
            (v as f64 * 1e6).round() as i64
        }
        (r(p[0]), r(p[1]), r(p[2]))
    }

    /// Холмистая тестовая сетка 65×65, шаг 1 м, мины в (−32,−32).
    fn hills() -> HeightGrid {
        let nx = 65;
        let nz = 65;
        let mut heights = vec![0.0; nx * nz];
        for iz in 0..nz {
            for ix in 0..nx {
                let x = ix as f32 - 32.0;
                let z = iz as f32 - 32.0;
                heights[iz * nx + ix] =
                    12.0 * (x * 0.11).sin() * (z * 0.13).cos() + 0.05 * (x * x + z * z).sqrt();
            }
        }
        HeightGrid::new(nx, nz, [-32.0, -32.0], 1.0, heights).unwrap()
    }

    fn desc(name: &str, origin: [f32; 2], res: usize, skirt: f32, levels: usize) -> TileDesc {
        TileDesc {
            name: name.to_string(),
            origin,
            size: 16.0,
            res,
            skirt,
            uv_scale: 0.125,
            lod_levels: levels,
        }
    }

    /// Граничные вершины сетки уровня level (без юбки — только сетка).
    fn boundary_positions(cpu: &CpuMesh, res: usize) -> Vec<[f32; 3]> {
        cpu.vertices[..res * res]
            .iter()
            .enumerate()
            .filter(|(i, _)| {
                let (ix, iz) = (i % res, i / res);
                ix == 0 || iz == 0 || ix == res - 1 || iz == res - 1
            })
            .map(|(_, v)| [v[0], v[1], v[2]])
            .collect()
    }

    #[test]
    fn tile_seams_match_across_neighbors() {
        let grid = hills();
        let a = build_tile(&grid, &desc("a", [-32.0, -32.0], 17, 0.0, 1)).unwrap();
        let b = build_tile(&grid, &desc("b", [-16.0, -32.0], 17, 0.0, 1)).unwrap();
        let c = build_tile(&grid, &desc("c", [-32.0, -16.0], 17, 0.0, 1)).unwrap();
        // Восточный край A == западный край B (мир совпадает координатами).
        for iz in 0..17 {
            let east = a.cpu.vertices[iz * 17 + 16];
            let west = b.cpu.vertices[iz * 17];
            let ea = vert_world_pos(&east, [-32.0, -32.0]);
            let wb = vert_world_pos(&west, [-16.0, -32.0]);
            assert_eq!(pos_key(ea), pos_key(wb), "стык по X на iz={iz}");
            // Нормали на шве непрерывны (обе из глобальной сетки).
            assert_eq!(
                pos_key([east[3], east[4], east[5]]),
                pos_key([west[3], west[4], west[5]])
            );
        }
        // Северный край A == южный край C.
        for ix in 0..17 {
            let north = a.cpu.vertices[16 * 17 + ix];
            let south = c.cpu.vertices[ix];
            let na = vert_world_pos(&north, [-32.0, -32.0]);
            let sc = vert_world_pos(&south, [-32.0, -16.0]);
            assert_eq!(pos_key(na), pos_key(sc), "стык по Z на ix={ix}");
        }
    }

    #[test]
    fn lod_decimation_is_subset_of_lod0() {
        let grid = hills();
        let tile = build_tile(&grid, &desc("t", [-32.0, -32.0], 33, 0.0, 3)).unwrap();
        assert_eq!(tile.lods.len(), 2);
        // Вершина (ix, iz) уровня 1 (res 17) == вершина (ix·2, iz·2) LOD0.
        let level = &tile.lods[0]; // res 17
        assert_eq!(level.vertices.len(), 17 * 17);
        for iz in 0..17 {
            for ix in 0..17 {
                let v = level.vertices[iz * 17 + ix];
                let base = tile.cpu.vertices[(iz * 2) * 33 + ix * 2];
                assert_eq!(
                    pos_key([v[0], v[1], v[2]]),
                    pos_key([base[0], base[1], base[2]])
                );
            }
        }
        // Край уровня 2 (res 9) — подмножество края LOD0 (res 33).
        let coarse = &tile.lods[1];
        assert_eq!(coarse.vertices.len(), 9 * 9);
        let coarse_edge: std::collections::HashSet<_> = boundary_positions(coarse, 9)
            .into_iter()
            .map(pos_key)
            .collect();
        let fine_edge: std::collections::HashSet<_> = boundary_positions(&tile.cpu, 33)
            .into_iter()
            .map(pos_key)
            .collect();
        assert!(coarse_edge.is_subset(&fine_edge));
    }

    #[test]
    fn skirt_sits_below_edge_and_faces_outward() {
        let grid = hills();
        let depth = 2.5;
        let tile = build_tile(&grid, &desc("t", [-32.0, -32.0], 9, depth, 1)).unwrap();
        let res = 9;
        let grid_verts = res * res;
        // Кольцо юбки: 4·(res−1) вершин.
        assert_eq!(tile.cpu.vertices.len(), grid_verts + 4 * (res - 1));
        for i in 0..4 * (res - 1) {
            let s = tile.cpu.vertices[grid_verts + i];
            // Юбка ниже своей кромки ровно на depth.
            let top = *tile.cpu.vertices[..grid_verts]
                .iter()
                .find(|v| (v[0] - s[0]).abs() < 1e-6 && (v[2] - s[2]).abs() < 1e-6)
                .unwrap();
            assert!(
                (top[1] - s[1] - depth).abs() < 1e-4,
                "юбка на depth ниже кромки"
            );
        }
        // Геометрические нормали юбочных треугольников направлены вниз/наружу.
        for tri in tile.cpu.indices.chunks_exact(3) {
            let a = tile.cpu.vertices[tri[0] as usize];
            if tri.iter().all(|&i| (i as usize) < grid_verts) {
                continue; // сетка
            }
            let b = tile.cpu.vertices[tri[1] as usize];
            let c = tile.cpu.vertices[tri[2] as usize];
            let p0 = [a[0], a[1], a[2]];
            let p1 = [b[0], b[1], b[2]];
            let p2 = [c[0], c[1], c[2]];
            let n = cross(sub(p1, p0), sub(p2, p0));
            let up = n[1] / len(n);
            assert!(up <= 1e-4, "нормаль юбки не смотрит вверх: {up}");
        }
    }

    #[test]
    fn tile_roundtrips_through_gem_with_bvh() {
        let grid = hills();
        let tile = build_tile(&grid, &desc("rt", [-32.0, -32.0], 17, 2.0, 2)).unwrap();
        let bytes = gem::write_mesh_bytes_full(
            &tile.name,
            &tile.cpu,
            &[],
            &tile
                .lods
                .iter()
                .map(|cpu| GemLodSource { cpu, surfaces: &[] })
                .collect::<Vec<_>>(),
            None,
            None,
            &[],
        )
        .unwrap();
        let read = gem::read_mesh_bytes(&bytes).unwrap();
        assert_eq!(read.lods.len(), 1);
        assert_eq!(read.cpu.vertices.len(), tile.cpu.vertices.len());
        assert!(read.bvh.is_some(), "TriBvh запёкся");
        // Позиции вершин прошли без потерь (нормали октэдр SNORM16 — ~1e-3).
        for (a, b) in read.cpu.vertices.iter().zip(&tile.cpu.vertices) {
            for k in 0..3 {
                assert!(
                    (a[k] - b[k]).abs() < 1e-4,
                    "позиция вершины {k}: {} vs {}",
                    a[k],
                    b[k]
                );
            }
        }
        // AABB (из вершин — у GemMesh поля нет) покрывает высоты сетки.
        let max_h = grid
            .heights
            .iter()
            .copied()
            .fold(f32::NEG_INFINITY, f32::max);
        let max_y = read
            .cpu
            .vertices
            .iter()
            .map(|v| v[1])
            .fold(f32::NEG_INFINITY, f32::max);
        let min_y = read
            .cpu
            .vertices
            .iter()
            .map(|v| v[1])
            .fold(f32::INFINITY, f32::min);
        assert!(max_y <= max_h + 1e-3);
        assert!(min_y < 0.0);
    }

    #[test]
    fn bvh_raycast_hits_tile_after_file_roundtrip() {
        let grid = hills();
        let tile = build_tile(&grid, &desc("rt", [-32.0, -32.0], 17, 2.0, 1)).unwrap();
        // Луч вниз внутри тайла (мир: [-32..-16)², локаль [0..16)²).
        let o = [-24.0f32, 50.0, -24.0];
        let d = [0.0f32, -1.0, 0.0];
        let local_o = [o[0] + 32.0, o[1], o[2] + 32.0];
        let fresh = crate::tri_bvh::TriBvh::build(&tile.cpu);
        let h = fresh
            .raycast(&tile.cpu, local_o.into(), d.into())
            .expect("свежий BVH бьёт в тайл");
        let expect = grid.height(o[0], o[2]);
        assert!((local_o[1] - h.t - expect).abs() < 0.05);
        // Тот же рейкаст по BVH, прочитанному из записанного файла.
        let bytes = gem::write_mesh_bytes(&tile.name, &tile.cpu, &[], None, None).unwrap();
        let read = gem::read_mesh_bytes(&bytes).unwrap();
        let bvh = read.bvh.expect("bvh в файле");
        let h2 = bvh
            .raycast(&read.cpu, local_o.into(), d.into())
            .expect("файловый BVH бьёт в тайл");
        assert_eq!(h2.tri, h.tri);
        assert!((h2.t - h.t).abs() < 1e-4);
    }

    #[test]
    fn desc_validation_catches_bad_res() {
        let grid = hills();
        // Чётное res.
        assert!(build_tile(&grid, &desc("bad", [0.0, 0.0], 16, 0.0, 1)).is_err());
        // 18 не делится на 8 для 4 уровней (17 вершин — валидны: 16/8 = 2).
        assert!(build_tile(&grid, &desc("bad", [0.0, 0.0], 19, 0.0, 4)).is_err());
        // За капом уровней.
        assert!(build_tile(&grid, &desc("bad", [0.0, 0.0], 33, 0.0, 5)).is_err());
    }

    fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
        [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
    }
    fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    }
    fn len(a: [f32; 3]) -> f32 {
        a[0].hypot(a[1]).hypot(a[2])
    }
}
