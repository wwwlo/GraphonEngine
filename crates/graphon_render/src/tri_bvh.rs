//! Запечённый треугольный BVH (этап 16f): строится писателем `.gem`
//! (блок TRIS), хранится в файле и в [`crate::mesh::MeshAsset`] — CPU-
//! рейкаст по геометрии для пикинга/будущей физики, как spatial tree у
//! Unigine `.mesh`. CPU-only: GPU-трассировка ездит по прокси-BVH
//! ([`crate::bvh`]) — тот строится per-frame над боксами инстансов.
//!
//! Файл-формат блока TRIS (внутри LZ4-блоба `.gem`):
//! ```text
//! u32 node_count
//! nodes × 36 Б: u8 axis (0/1/2; 0xFF = лист), u8[3] pad,
//!               i32 a, i32 b  (интерьер: потомки; лист: первый треуг. в
//!                              tri_order / число треугольников),
//!               f32 min[3], f32 max[3]
//! u32 tri_count, u32 tri_order[tri_count]
//! ```
//! Построение — 16-биновый object SAH с медианным fallback:
//! детерминированное, глубина ≤ 30, лист ≤ 4 треугольников.

use glam::Vec3;

use crate::mesh::CpuMesh;

/// Ось листового узла (интерьеры несут 0/1/2).
pub const NODE_AXIS_LEAF: u8 = 0xFF;
/// Размер узла в файле: axis+pad (4) + a+b (8) + bbox (24).
pub const NODE_BYTES: usize = 36;
/// Максимум треугольников в листе.
const LEAF_TRIS: usize = 4;

/// Запечённый BVH над треугольниками одного меша.
#[derive(Clone, Debug, Default)]
pub struct TriBvh {
    /// Узлы в порядке построения (корень — 0).
    pub nodes: Vec<TriNode>,
    /// Порядок треугольников: диапазон листа ссылается сюда, значения —
    /// номера треугольников (позиция в `indices` меша, тройками).
    pub tri_order: Vec<u32>,
}

#[derive(Clone, Copy, Debug)]
pub struct TriNode {
    /// Ось разбиения 0/1/2; [`NODE_AXIS_LEAF`] — лист.
    pub axis: u8,
    /// Интерьер: индексы потомков. Лист: a = смещение в tri_order,
    /// b = число треугольников.
    pub a: i32,
    pub b: i32,
    pub min: [f32; 3],
    pub max: [f32; 3],
}

/// Хит рейкаста: дистанция вдоль луча, номер треугольника и барицентрика.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TriHit {
    pub t: f32,
    pub tri: u32,
    /// Веса вершин треугольника `[a, b, c]`: `bary = [1-u-v, u, v]`, сумма
    /// единица. Точка хита = `a·bary[0] + b·bary[1] + c·bary[2]`.
    pub bary: [f32; 3],
}

impl TriBvh {
    /// Binned SAH над треугольниками. Пустой меш — пустое дерево.
    pub fn build(cpu: &CpuMesh) -> TriBvh {
        Self::build_with_sah(cpu, true)
    }

    fn build_with_sah(cpu: &CpuMesh, use_sah: bool) -> TriBvh {
        let tri_count = cpu.indices.len() / 3;
        let mut bvh = TriBvh::default();
        if tri_count == 0 {
            return bvh;
        }
        // Предвычисленные bbox и центроиды треугольников.
        let mut mins = Vec::with_capacity(tri_count);
        let mut maxs = Vec::with_capacity(tri_count);
        let mut cents = Vec::with_capacity(tri_count);
        for tri in 0..tri_count {
            let at = cpu.indices[tri * 3] as usize;
            let bt = cpu.indices[tri * 3 + 1] as usize;
            let ct = cpu.indices[tri * 3 + 2] as usize;
            let a = cpu.vertices[at];
            let b = cpu.vertices[bt];
            let c = cpu.vertices[ct];
            let mut min = [0.0f32; 3];
            let mut max = [0.0f32; 3];
            let mut cent = [0.0f32; 3];
            for k in 0..3 {
                min[k] = a[k].min(b[k]).min(c[k]);
                max[k] = a[k].max(b[k]).max(c[k]);
                cent[k] = (a[k] + b[k] + c[k]) / 3.0;
            }
            mins.push(min);
            maxs.push(max);
            cents.push(cent);
        }
        bvh.tri_order = (0..tri_count as u32).collect();
        build_rec(
            &mut bvh.nodes,
            &mut bvh.tri_order,
            &mins,
            &maxs,
            &cents,
            0,
            tri_count,
            0,
            use_sah,
        );
        bvh
    }

    /// Ближайший хит луча по треугольникам меша. `dir` не обязан быть
    /// нормализован — `t` в единицах |dir| (пикер передаёт единичный).
    pub fn raycast(&self, cpu: &CpuMesh, origin: Vec3, dir: Vec3) -> Option<TriHit> {
        if self.nodes.is_empty() {
            return None;
        }
        let origin = origin.to_array();
        let dir = dir.to_array();
        let mut best_t = f32::INFINITY;
        let mut best_tri: Option<u32> = None;
        let mut best_bary = [0.0f32; 3];
        // Глубина медианного BVH ≤ 2·log2(tri_count)+1: стека 64 хватает
        // с запасом на миллиарды треугольников; защита от переполнения —
        // пропуск (достижимо только на битых данных).
        let mut stack = [0u32; 64];
        let mut sp = 0usize;
        stack[sp] = 0;
        sp += 1;
        while sp > 0 {
            sp -= 1;
            let node = &self.nodes[stack[sp] as usize];
            if !slab_hit(node.min, node.max, &origin, &dir, best_t) {
                continue;
            }
            if node.axis == NODE_AXIS_LEAF {
                for k in 0..node.b {
                    let tri = self.tri_order[node.a as usize + k as usize];
                    if let Some((t, u, v)) = ray_tri(cpu, &origin, &dir, tri) {
                        if t < best_t {
                            best_t = t;
                            best_tri = Some(tri);
                            best_bary = [1.0 - u - v, u, v];
                        }
                    }
                }
            } else if sp + 2 <= stack.len() {
                stack[sp] = node.a as u32;
                sp += 1;
                stack[sp] = node.b as u32;
                sp += 1;
            }
        }
        best_tri.map(|tri| TriHit {
            t: best_t,
            tri,
            bary: best_bary,
        })
    }

    /// Байты блока TRIS (см. формат в шапке модуля).
    pub fn write_bytes(&self) -> Vec<u8> {
        let mut out =
            Vec::with_capacity(4 + self.nodes.len() * NODE_BYTES + 4 + self.tri_order.len() * 4);
        out.extend_from_slice(&(self.nodes.len() as u32).to_le_bytes());
        for n in &self.nodes {
            out.push(n.axis);
            out.extend_from_slice(&[0u8; 3]);
            out.extend_from_slice(&n.a.to_le_bytes());
            out.extend_from_slice(&n.b.to_le_bytes());
            for k in 0..3 {
                out.extend_from_slice(&n.min[k].to_le_bytes());
            }
            for k in 0..3 {
                out.extend_from_slice(&n.max[k].to_le_bytes());
            }
        }
        out.extend_from_slice(&(self.tri_order.len() as u32).to_le_bytes());
        for t in &self.tri_order {
            out.extend_from_slice(&t.to_le_bytes());
        }
        out
    }

    /// k AABB-поддеревьев, покрывающих меш (k-OBB прокси GI/PT, stage.rs
    /// build_gi_scene). Жадный top-down: от корня, разворачиваем интерьер
    /// с наибольшей площадью поверхности, пока не наберём k листьев. Дерево
    /// уже несёт AABB каждого поддерева — работа чисто по узлам, геометрия
    /// не трогается. Пустое дерево → пусто (вызывающий падает на единый
    /// AABB меша). Детерминировано: обход по возрастанию индекса узла.
    pub fn obb_k(&self, k: usize) -> Vec<([f32; 3], [f32; 3])> {
        if k == 0 || self.nodes.is_empty() {
            return Vec::new();
        }
        let surface = |n: &TriNode| {
            let e = [
                n.max[0] - n.min[0],
                n.max[1] - n.min[1],
                n.max[2] - n.min[2],
            ];
            2.0 * (e[0] * e[1] + e[1] * e[2] + e[2] * e[0])
        };
        // Выбранные поддеревья (индексы узлов); интерьер разворачивается в
        // двух детей, пока счёт не достигнет k или всех листьев дерева.
        let mut chosen: Vec<u32> = vec![0];
        loop {
            let leaves = chosen
                .iter()
                .filter(|&&i| self.nodes[i as usize].axis == NODE_AXIS_LEAF)
                .count();
            if chosen.len() >= k || leaves == chosen.len() {
                break;
            }
            // Интерьер с максимальной площадью; строгий > — первый максимум
            // (меньший индекс узла), тай-брейк детерминирован.
            let mut best_pos = 0usize;
            let mut best_surface = f32::NEG_INFINITY;
            for (pos, &i) in chosen.iter().enumerate() {
                let n = &self.nodes[i as usize];
                if n.axis == NODE_AXIS_LEAF {
                    continue;
                }
                let s = surface(n);
                if s > best_surface {
                    best_surface = s;
                    best_pos = pos;
                }
            }
            let node = self.nodes[chosen[best_pos] as usize];
            chosen.swap_remove(best_pos);
            chosen.push(node.a as u32);
            chosen.push(node.b as u32);
        }
        chosen.sort_unstable();
        chosen
            .into_iter()
            .map(|i| {
                let n = &self.nodes[i as usize];
                (n.min, n.max)
            })
            .collect()
    }

    /// Читает блок TRIS: валидация counts до аллокаций, битые данные — Err.
    pub fn read_bytes(data: &[u8]) -> Result<TriBvh, String> {
        let mut pos = 0usize;
        let mut take = |n: usize| -> Result<&[u8], String> {
            let end = pos
                .checked_add(n)
                .ok_or_else(|| "tri_bvh: переполнение адреса".to_string())?;
            if end > data.len() {
                return Err(format!(
                    "tri_bvh: оборван ({n} Б с {pos}, всего {})",
                    data.len()
                ));
            }
            let s = &data[pos..end];
            pos = end;
            Ok(s)
        };
        let u32_at = |b: &[u8]| u32::from_le_bytes(b.try_into().unwrap());
        let f32_at = |b: &[u8]| f32::from_le_bytes(b.try_into().unwrap());

        let node_count = u32_at(take(4)?) as usize;
        // Узел минимум 36 Б: кап аллокаций от размера данных.
        if node_count > data.len() / NODE_BYTES + 1 {
            return Err(format!(
                "tri_bvh: узлов {node_count} при данных {}",
                data.len()
            ));
        }
        let mut nodes = Vec::with_capacity(node_count);
        for _ in 0..node_count {
            let raw = take(NODE_BYTES)?;
            nodes.push(TriNode {
                axis: raw[0],
                a: i32::from_le_bytes(raw[4..8].try_into().unwrap()),
                b: i32::from_le_bytes(raw[8..12].try_into().unwrap()),
                min: [
                    f32_at(raw[12..16].try_into().unwrap()),
                    f32_at(raw[16..20].try_into().unwrap()),
                    f32_at(raw[20..24].try_into().unwrap()),
                ],
                max: [
                    f32_at(raw[24..28].try_into().unwrap()),
                    f32_at(raw[28..32].try_into().unwrap()),
                    f32_at(raw[32..36].try_into().unwrap()),
                ],
            });
        }
        let tri_count = u32_at(take(4)?) as usize;
        if tri_count > data.len() / 4 + 1 {
            return Err(format!(
                "tri_bvh: треугольников {tri_count} при данных {}",
                data.len()
            ));
        }
        let mut tri_order = Vec::with_capacity(tri_count);
        for _ in 0..tri_count {
            tri_order.push(u32_at(take(4)?));
        }
        Ok(TriBvh { nodes, tri_order })
    }
}

/// Рекурсивное построение: сортирует `order[start..end]`, кладёт узлы
/// в pre-order (корень диапазона — первый). Возвращает индекс узла.
fn build_rec(
    nodes: &mut Vec<TriNode>,
    order: &mut [u32],
    mins: &[[f32; 3]],
    maxs: &[[f32; 3]],
    cents: &[[f32; 3]],
    start: usize,
    end: usize,
    depth: u32,
    use_sah: bool,
) -> i32 {
    let mut min = [f32::MAX; 3];
    let mut max = [f32::MIN; 3];
    for &t in &order[start..end] {
        for k in 0..3 {
            min[k] = min[k].min(mins[t as usize][k]);
            max[k] = max[k].max(maxs[t as usize][k]);
        }
    }
    let idx = nodes.len() as i32;
    nodes.push(TriNode {
        axis: 0,
        a: 0,
        b: 0,
        min,
        max,
    });

    if end - start <= LEAF_TRIS {
        nodes[idx as usize] = TriNode {
            axis: NODE_AXIS_LEAF,
            a: start as i32,
            b: (end - start) as i32,
            min,
            max,
        };
        return idx;
    }
    let (axis, left_count) = crate::sah::partition(
        &mut order[start..end],
        |&t| {
            (
                Vec3::from_array(mins[t as usize]),
                Vec3::from_array(maxs[t as usize]),
            )
        },
        |&t| Vec3::from_array(cents[t as usize]),
        depth,
        LEAF_TRIS,
        use_sah,
    );
    let mid = start + left_count;
    let left = build_rec(
        nodes,
        order,
        mins,
        maxs,
        cents,
        start,
        mid,
        depth + 1,
        use_sah,
    );
    let right = build_rec(
        nodes,
        order,
        mins,
        maxs,
        cents,
        mid,
        end,
        depth + 1,
        use_sah,
    );
    nodes[idx as usize] = TriNode {
        axis: axis as u8,
        a: left,
        b: right,
        min,
        max,
    };
    idx
}

/// Пересечение луча с AABB: slab-тест, t в [0, tmax).
fn slab_hit(min: [f32; 3], max: [f32; 3], origin: &[f32; 3], dir: &[f32; 3], tmax: f32) -> bool {
    let mut t0 = 0.0f32;
    let mut t1 = tmax;
    for k in 0..3 {
        // dir[k] = 0 даёт ±inf — стандартный трюк честно отбрасывает
        // сегмент вне плоскости; NaN возможен только при origin на грани.
        let inv = 1.0 / dir[k];
        let mut n0 = (min[k] - origin[k]) * inv;
        let mut n1 = (max[k] - origin[k]) * inv;
        if n0 > n1 {
            std::mem::swap(&mut n0, &mut n1);
        }
        t0 = t0.max(n0);
        t1 = t1.min(n1);
        if t0 > t1 {
            return false;
        }
    }
    true
}

/// Möller–Trumbore: пересечение луча с треугольником (t > 1e-6).
/// Возвращает `(t, u, v)`; барицентрика — `[1-u-v, u, v]`.
fn ray_tri(cpu: &CpuMesh, origin: &[f32; 3], dir: &[f32; 3], tri: u32) -> Option<(f32, f32, f32)> {
    let i = tri as usize * 3;
    if i + 2 >= cpu.indices.len() {
        return None;
    }
    let at = cpu.vertices.get(cpu.indices[i] as usize)?;
    let bt = cpu.vertices.get(cpu.indices[i + 1] as usize)?;
    let ct = cpu.vertices.get(cpu.indices[i + 2] as usize)?;
    let a = Vec3::from_array([at[0], at[1], at[2]]);
    let b = Vec3::from_array([bt[0], bt[1], bt[2]]);
    let c = Vec3::from_array([ct[0], ct[1], ct[2]]);
    let origin = Vec3::from_array(*origin);
    let dir = Vec3::from_array(*dir);
    let e1 = b - a;
    let e2 = c - a;
    let p = dir.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let s = origin - a;
    let u = s.dot(p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(e1);
    let v = dir.dot(q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = e2.dot(q) * inv;
    (t > 1e-6).then_some((t, u, v))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::{cube, plane};

    fn weighted_cost(tree: &TriBvh) -> f64 {
        tree.nodes
            .iter()
            .map(|n| {
                let e = Vec3::from_array(n.max).as_dvec3() - Vec3::from_array(n.min).as_dvec3();
                let weight = if n.axis == NODE_AXIS_LEAF {
                    n.b as f64
                } else {
                    1.0
                };
                2.0 * (e.x * e.y + e.y * e.z + e.z * e.x) * weight
            })
            .sum()
    }

    #[test]
    fn sah_static_cluster_cost_and_leaf_contract() {
        let mut cpu = CpuMesh {
            vertices: Vec::new(),
            indices: Vec::new(),
        };
        for i in 0..65 {
            let x = if i == 64 { 1000.0 } else { i as f32 * 0.01 };
            let first = cpu.vertices.len() as u32;
            for p in [[x, 0.0, 0.0], [x, 1.0, 0.0], [x, 0.0, 1.0]] {
                let mut v = [0.0; 16];
                v[..3].copy_from_slice(&p);
                cpu.vertices.push(v);
            }
            cpu.indices.extend([first, first + 1, first + 2]);
        }
        let sah = TriBvh::build(&cpu);
        let median = TriBvh::build_with_sah(&cpu, false);
        assert!(weighted_cost(&sah) < weighted_cost(&median));
        assert_eq!(sah.write_bytes(), TriBvh::build(&cpu).write_bytes());
        for i in [0, 17, 64] {
            let x = if i == 64 { 1000.0 } else { i as f32 * 0.01 };
            let ray = Vec3::new(x + 0.001, 0.2, 0.2);
            let a = sah.raycast(&cpu, ray, Vec3::NEG_X).unwrap();
            let b = median.raycast(&cpu, ray, Vec3::NEG_X).unwrap();
            assert_eq!(a.tri, b.tri);
            assert!((a.t - b.t).abs() < 1e-6);
        }
        // Identical centroids used to produce an unbounded-size leaf.
        let mut coincident = cpu.clone();
        coincident.indices = [0, 1, 2].repeat(129);
        let tree = TriBvh::build(&coincident);
        let mut stack = vec![(0, 0)];
        let mut ids = Vec::new();
        while let Some((i, depth)) = stack.pop() {
            assert!(depth <= 30);
            let node = tree.nodes[i];
            if node.axis == NODE_AXIS_LEAF {
                assert!((1..=4).contains(&node.b));
                ids.extend_from_slice(&tree.tri_order[node.a as usize..(node.a + node.b) as usize]);
            } else {
                stack.push((node.a as usize, depth + 1));
                stack.push((node.b as usize, depth + 1));
            }
        }
        ids.sort_unstable();
        assert_eq!(ids, (0..129).collect::<Vec<_>>());
    }

    fn cube_mesh() -> CpuMesh {
        cube()
    }

    /// Луч из +X к центру куба: хит на грани x=0.5 в t = 5 − 0.5.
    #[test]
    fn raycast_hits_cube_face() {
        let cpu = cube_mesh();
        let bvh = TriBvh::build(&cpu);
        let hit = bvh
            .raycast(&cpu, Vec3::new(5.0, 0.0, 0.0), Vec3::new(-1.0, 0.0, 0.0))
            .expect("хит");
        assert!((hit.t - 4.5).abs() < 1e-4, "t={}", hit.t);
        // Обратный луч изнутри тоже ловит грань (+X из центра).
        let hit2 = bvh
            .raycast(&cpu, Vec3::ZERO, Vec3::new(1.0, 0.0, 0.0))
            .expect("хит изнутри");
        assert!((hit2.t - 0.5).abs() < 1e-4);
        // Мимо куба — None.
        assert!(bvh
            .raycast(&cpu, Vec3::new(5.0, 5.0, 0.0), Vec3::new(-1.0, 0.0, 0.0))
            .is_none());
    }

    /// Барицентрика хита восстанавливает точку пересечения: сумма весов 1,
    /// веса в [0, 1], `a·b0 + b·b1 + c·b2 = origin + t·dir`.
    #[test]
    fn raycast_bary_recovers_hit_point() {
        let cpu = cube_mesh();
        let bvh = TriBvh::build(&cpu);
        let pos = |i: u32| {
            let v = cpu.vertices[i as usize];
            Vec3::new(v[0], v[1], v[2])
        };
        let rays = [
            (Vec3::new(5.0, 0.0, 0.0), Vec3::NEG_X),
            (Vec3::new(0.3, 5.0, 0.2), Vec3::NEG_Y),
            (Vec3::new(0.0, 0.0, 5.0), Vec3::NEG_Z),
            (Vec3::new(-5.0, 0.1, 0.2), Vec3::new(2.0, 0.0, 0.0)),
        ];
        for (origin, dir) in rays {
            let hit = bvh.raycast(&cpu, origin, dir).expect("хит");
            let sum: f32 = hit.bary.iter().sum();
            assert!((sum - 1.0).abs() < 1e-5, "луч {origin:?}: сумма bary {sum}");
            for &w in &hit.bary {
                assert!(
                    (0.0..=1.0).contains(&w),
                    "луч {origin:?}: вес {w} вне [0, 1]"
                );
            }
            let i = hit.tri as usize * 3;
            let a = pos(cpu.indices[i]);
            let b = pos(cpu.indices[i + 1]);
            let c = pos(cpu.indices[i + 2]);
            let by_bary = a * hit.bary[0] + b * hit.bary[1] + c * hit.bary[2];
            let expected = origin + dir * hit.t;
            assert!(
                (by_bary - expected).length() < 1e-4,
                "луч {origin:?}: точка по bary {by_bary:?} vs {expected:?}"
            );
        }
    }

    /// Ближайший хит BVH = ближайший хит полного перебора (набор лучей
    /// по кубу и «полю» треугольников).
    #[test]
    fn raycast_matches_bruteforce() {
        let mut cpu = plane();
        let cube = cube_mesh();
        let base = cpu.vertices.len() as u32;
        cpu.vertices.extend(cube.vertices);
        cpu.indices.extend(cube.indices.iter().map(|i| i + base));

        let bvh = TriBvh::build(&cpu);
        let brute = |origin: Vec3, dir: Vec3| -> Option<(f32, u32)> {
            let mut best: Option<(f32, u32)> = None;
            for tri in 0..(cpu.indices.len() / 3) as u32 {
                if let Some((t, _, _)) = ray_tri(&cpu, &origin.to_array(), &dir.to_array(), tri) {
                    if best.map(|(bt, _)| t < bt).unwrap_or(true) {
                        best = Some((t, tri));
                    }
                }
            }
            best
        };
        let rays = [
            (Vec3::new(3.0, 4.0, 5.0), Vec3::new(-1.0, -1.0, -1.0)),
            // (не по центру квада: на диагонали два треугольника дают
            // одинаковый t, и «ближайший» легитимно неоднозначен)
            (Vec3::new(0.1, 3.0, 0.2), Vec3::new(0.0, -1.0, 0.0)),
            (Vec3::new(-5.0, 0.2, 0.35), Vec3::new(1.0, 0.0, 0.0)),
            (Vec3::new(0.1, 0.1, 5.0), Vec3::new(0.0, 0.0, -1.0)),
            (Vec3::new(5.0, 5.0, 5.0), Vec3::new(-1.0, -1.0, -1.0)),
            (Vec3::new(0.0, 0.0, 5.0), Vec3::new(0.0, 1.0, 0.0)), // мимо
        ];
        for (origin, dir) in rays {
            let via_bvh = bvh.raycast(&cpu, origin, dir);
            let via_brute = brute(origin, dir);
            // t обязана совпасть; номер треугольника сравниваем только при
            // однозначном хите: лучи вдоль рёбер/диагоналей дают равные t
            // у нескольких треугольников, и «ближайший» зависит от порядка
            // обхода листа (легитимная неоднозначность, не ошибка).
            match (via_bvh, via_brute) {
                (None, None) => {}
                (Some(h), Some((bt, btri))) => {
                    assert!(
                        (h.t - bt).abs() < 1e-4,
                        "луч {origin:?} → {dir:?}: t {} vs {bt}",
                        h.t
                    );
                    let tri_t = ray_tri(&cpu, &origin.to_array(), &dir.to_array(), h.tri);
                    assert!(
                        tri_t
                            .map(|(t, _, _)| (t - bt).abs() < 1e-4)
                            .unwrap_or(false),
                        "луч {origin:?}: треугольник BVH {} даёт иную t, чем перебор ({btri})",
                        h.tri
                    );
                }
                (a, b) => panic!("луч {origin:?} → {dir:?}: BVH {a:?} vs перебор {b:?}"),
            }
        }
    }

    /// Многотреугольный меш (колхоз-сфера, 1568 треугольников): BVH даёт
    /// тот же ближайший хит, что перебор; листья не пустые.
    #[test]
    fn raycast_sphere_matches_bruteforce() {
        let rings = 28;
        let sectors = 28;
        let mut vertices = Vec::new();
        for r in 0..=rings {
            let phi = std::f32::consts::PI * r as f32 / rings as f32;
            for s in 0..=sectors {
                let theta = 2.0 * std::f32::consts::PI * s as f32 / sectors as f32;
                vertices.push(crate::mesh::with_color(
                    [
                        phi.sin() * theta.cos(),
                        phi.cos(),
                        phi.sin() * theta.sin(),
                        0.0,
                        1.0,
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                    ],
                    crate::mesh::VERTEX_COLOR_WHITE,
                ));
            }
        }
        let mut indices = Vec::new();
        for r in 0..rings {
            for s in 0..sectors {
                let a = (r * (sectors + 1) + s) as u32;
                let b = a + sectors as u32 + 1;
                indices.extend([a, b, a + 1, b, b + 1, a + 1]);
            }
        }
        let cpu = CpuMesh { vertices, indices };
        let bvh = TriBvh::build(&cpu);
        assert!(bvh.nodes.len() > 10, "дерево реально ветвится");

        let brute = |origin: Vec3, dir: Vec3| -> Option<(f32, u32, [f32; 3])> {
            let mut best: Option<(f32, u32, [f32; 3])> = None;
            for tri in 0..(cpu.indices.len() / 3) as u32 {
                if let Some((t, u, v)) = ray_tri(&cpu, &origin.to_array(), &dir.to_array(), tri) {
                    if best.map(|(bt, ..)| t < bt).unwrap_or(true) {
                        best = Some((t, tri, [1.0 - u - v, u, v]));
                    }
                }
            }
            best
        };
        let rays = [
            (Vec3::new(3.0, 1.0, 2.0), Vec3::new(-1.0, -0.3, -0.6)),
            (Vec3::new(0.0, -3.0, 0.0), Vec3::new(0.0, 1.0, 0.0)),
            (Vec3::new(2.0, 2.0, -2.0), Vec3::new(-1.0, -1.0, 1.0)),
            (Vec3::new(1.0, 5.0, 1.0), Vec3::new(0.0, -1.0, 0.0)),
        ];
        for (origin, dir) in rays {
            let via_bvh = bvh.raycast(&cpu, origin, dir);
            let via_brute = brute(origin, dir);
            assert_eq!(
                via_bvh.map(|h| (h.t, h.tri)),
                via_brute.map(|(t, tri, _)| (t, tri)),
                "луч {origin:?} → {dir:?}"
            );
            // Барицентрика BVH совпадает с перебором на том же треугольнике.
            if let (Some(h), Some((_, _, bb))) = (via_bvh, via_brute) {
                for k in 0..3 {
                    assert!(
                        (h.bary[k] - bb[k]).abs() < 1e-4,
                        "луч {origin:?} → {dir:?}: bary[{k}] {} vs {}",
                        h.bary[k],
                        bb[k]
                    );
                }
            }
        }
    }

    /// Пустой меш: дерево пустое, рейкаст — None, серилизация round-trip.
    #[test]
    fn empty_mesh_and_bytes_round_trip() {
        let empty = CpuMesh {
            vertices: vec![],
            indices: vec![],
        };
        let bvh = TriBvh::build(&empty);
        assert!(bvh.nodes.is_empty());
        assert!(bvh.raycast(&empty, Vec3::ONE, Vec3::NEG_X).is_none());

        let cpu = cube_mesh();
        let bvh = TriBvh::build(&cpu);
        let bytes = bvh.write_bytes();
        let read = TriBvh::read_bytes(&bytes).expect("читается");
        assert_eq!(read.nodes.len(), bvh.nodes.len());
        assert_eq!(read.tri_order, bvh.tri_order);
        for (a, b) in read.nodes.iter().zip(&bvh.nodes) {
            assert_eq!(a.axis, b.axis);
            assert_eq!(a.a, b.a);
            assert_eq!(a.b, b.b);
        }
        let hit = read
            .raycast(&cpu, Vec3::new(5.0, 0.0, 0.0), Vec3::NEG_X)
            .expect("хит после RT");
        assert!((hit.t - 4.5).abs() < 1e-4);
    }

    /// k-OBB (прокси GI/PT): куб даёт одну коробку = корню; покрытие полное
    /// (каждый лист дерева содержится в какой-то коробке); сумма объёмов не
    /// превышает объём корня; повторный вызов детерминирован.
    #[test]
    fn obb_k_covers_mesh_deterministically() {
        let cpu = crate::mesh::sphere(16, 16); // 512 треугольников
        let bvh = TriBvh::build(&cpu);
        let k = 3;

        let boxes = bvh.obb_k(k);
        assert_eq!(boxes.len(), k, "набирается ровно k коробок");
        assert_eq!(boxes, bvh.obb_k(k), "детерминизм");

        // k=1 — единая коробка = корень дерева = AABB меша.
        let one = bvh.obb_k(1);
        assert_eq!(one.len(), 1);
        let root = &bvh.nodes[0];
        assert_eq!(one[0].0, root.min, "k=1: min корня");
        assert_eq!(one[0].1, root.max, "k=1: max корня");

        // Покрытие: каждый лист содержится в какой-то из коробок.
        for (i, n) in bvh.nodes.iter().enumerate() {
            if n.axis != NODE_AXIS_LEAF {
                continue;
            }
            assert!(
                boxes.iter().any(|(bmin, bmax)| {
                    (0..3).all(|a| bmin[a] <= n.min[a] && n.max[a] <= bmax[a])
                }),
                "лист {i} не покрыт ни одной коробкой"
            );
        }

        // Сумма объёмов ≤ объёма корня (коробки не распирают меш).
        let volume =
            |b: &([f32; 3], [f32; 3])| (b.1[0] - b.0[0]) * (b.1[1] - b.0[1]) * (b.1[2] - b.0[2]);
        let root_v =
            (root.max[0] - root.min[0]) * (root.max[1] - root.min[1]) * (root.max[2] - root.min[2]);
        let sum: f32 = boxes.iter().map(volume).sum();
        assert!(sum <= root_v + 1e-3, "сумма объёмов {sum} > корня {root_v}");

        // Пустое дерево → пусто (fallback на единый AABB — за вызывающим).
        let empty = TriBvh::default();
        assert!(empty.obb_k(4).is_empty());
        assert!(bvh.obb_k(0).is_empty(), "k=0 → пусто");
    }

    /// Битые данные (counts гигантские, обрыв) — Err, не паника.
    #[test]
    fn corrupted_bytes_are_rejected() {
        let bytes = TriBvh::build(&cube_mesh()).write_bytes();
        assert!(TriBvh::read_bytes(&bytes[..bytes.len() / 2]).is_err());
        let mut bad = bytes.clone();
        bad[0..4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(TriBvh::read_bytes(&bad).is_err());
    }
}
