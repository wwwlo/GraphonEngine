//! Треугольная сетка с midphase-BVH (порт идеи Jolt MeshShape:
//! точная геометрия уровней; narrow phase ходит по дереву, а не по
//! всем треугольникам). Дерево — медианный сплит по центроидам
//! (тот же принцип, что у tri_bvh.rs рендера, но своё дерево:
//! крейт не зависит от рендера).

use glam::Vec3;

use crate::math::Aabb;

/// Узел BVH.
#[derive(Clone, Copy, Debug)]
struct Node {
    bounds: Aabb,
    /// Лист: left = start (в leaf_tris), right = count треугольников.
    /// Внутренний: left/right = индексы дочерних узлов.
    left: u32,
    right: u32,
    leaf: bool,
}

/// Треугольная сетка (вершины в локале тела; коллизии двусторонние).
pub struct TriMesh {
    vertices: Vec<Vec3>,
    triangles: Vec<[u32; 3]>,
    nodes: Vec<Node>,
    root: u32,
    bounds: Aabb,
    /// Индексы треугольников листьев подряд (диапазоны узлов сюда).
    leaf_tris: Vec<u32>,
}

// В snapshot пишем только исходную геометрию: BVH должен
// перестраиваться, иначе кэш может зависеть от версии алгоритма.
impl serde::Serialize for TriMesh {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serde::Serialize::serialize(&(&self.vertices, &self.triangles), serializer)
    }
}

impl<'de> serde::Deserialize<'de> for TriMesh {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (vertices, triangles): (Vec<Vec3>, Vec<[u32; 3]>) =
            serde::Deserialize::deserialize(deserializer)?;
        if vertices.len() > 2_000_000 || triangles.len() > 4_000_000 {
            return Err(serde::de::Error::custom(
                "snapshot mesh exceeds vertex/triangle limit",
            ));
        }
        if vertices.iter().any(|v| !v.is_finite())
            || triangles
                .iter()
                .flatten()
                .any(|&i| i as usize >= vertices.len())
        {
            return Err(serde::de::Error::custom(
                "snapshot mesh has nonfinite vertices or invalid indices",
            ));
        }
        Ok(Self::new(vertices, triangles))
    }
}

impl TriMesh {
    /// Построить сетку и BVH. Пустая/невалидная сетка — пустое дерево
    /// (ни с чем не коллизится, не паникует — как болванка rapier-версии).
    pub fn new(vertices: Vec<Vec3>, triangles: Vec<[u32; 3]>) -> Self {
        let mut bounds = Aabb::invalid();
        for &v in &vertices {
            bounds.include_point(v);
        }
        let mut mesh = Self {
            vertices,
            triangles,
            nodes: Vec::new(),
            root: u32::MAX,
            bounds: if bounds.min.x.is_finite() && bounds.max.x.is_finite() {
                bounds
            } else {
                Aabb::new(Vec3::ZERO, Vec3::ZERO)
            },
            leaf_tris: Vec::new(),
        };
        if !mesh.triangles.is_empty() && !mesh.vertices.is_empty() {
            let order: Vec<u32> = (0..mesh.triangles.len() as u32).collect();
            let root = mesh.split_node(&order);
            mesh.root = root;
        }
        mesh
    }

    pub fn bounds(&self) -> Aabb {
        self.bounds
    }

    /// Исходные локальные вершины. Read-only view используется адаптерами,
    /// которым нужна точная геометрия без доступа к внутреннему BVH.
    pub fn vertices(&self) -> &[Vec3] {
        &self.vertices
    }

    /// Исходные индексы треугольников в том же порядке, в котором строился BVH.
    pub fn triangles(&self) -> &[[u32; 3]] {
        &self.triangles
    }

    pub fn vertex(&self, i: u32) -> Vec3 {
        self.vertices[i as usize]
    }

    pub fn triangle(&self, i: u32) -> [Vec3; 3] {
        let t = self.triangles[i as usize];
        [
            self.vertices[t[0] as usize],
            self.vertices[t[1] as usize],
            self.vertices[t[2] as usize],
        ]
    }

    pub fn triangle_count(&self) -> usize {
        self.triangles.len()
    }

    fn triangle_centroid(&self, ti: u32) -> Vec3 {
        let t = self.triangles[ti as usize];
        (self.vertices[t[0] as usize] + self.vertices[t[1] as usize] + self.vertices[t[2] as usize])
            / 3.0
    }

    /// Рекурсивный медианный сплит по центроидам (порядок стабилен —
    /// детерминированный обход). Возвращает индекс созданного узла.
    fn split_node(&mut self, order: &[u32]) -> u32 {
        let mut bounds = Aabb::invalid();
        let mut centroid_bounds = Aabb::invalid();
        for &ti in order {
            bounds.include(&self.triangle_aabb(ti));
            centroid_bounds.include_point(self.triangle_centroid(ti));
        }
        let node_index = self.nodes.len() as u32;
        self.nodes.push(Node {
            bounds,
            left: 0,
            right: 0,
            leaf: false,
        });

        if order.len() <= 4 {
            let start = self.leaf_tris.len() as u32;
            self.leaf_tris.extend_from_slice(order);
            self.nodes[node_index as usize] = Node {
                bounds,
                left: start,
                right: order.len() as u32,
                leaf: true,
            };
            return node_index;
        }

        // Ось с наибольшим разбросом центроидов.
        let extent = centroid_bounds.size();
        let axis = if extent.x >= extent.y && extent.x >= extent.z {
            0
        } else if extent.y >= extent.z {
            1
        } else {
            2
        };
        let mut sorted = order.to_vec();
        sorted.sort_by(|&a, &b| {
            self.triangle_centroid(a)[axis]
                .partial_cmp(&self.triangle_centroid(b)[axis])
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let mid = sorted.len() / 2;
        let left_child = self.split_node(&sorted[..mid]);
        let right_child = self.split_node(&sorted[mid..]);
        self.nodes[node_index as usize].left = left_child;
        self.nodes[node_index as usize].right = right_child;
        node_index
    }

    fn triangle_aabb(&self, ti: u32) -> Aabb {
        let [a, b, c] = self.triangle(ti);
        let mut bb = Aabb::invalid();
        bb.include_point(a);
        bb.include_point(b);
        bb.include_point(c);
        bb
    }

    /// Обход: вызвать f для каждого треугольника листьев, пересекающих
    /// aabb. Ранний выход по f == false.
    pub fn for_each_triangle_overlapping(
        &self,
        aabb: &Aabb,
        mut f: impl FnMut(u32, [Vec3; 3]) -> bool,
    ) {
        if self.root == u32::MAX {
            return;
        }
        let mut stack = vec![self.root];
        while let Some(ni) = stack.pop() {
            let node = &self.nodes[ni as usize];
            if !node.bounds.overlaps(aabb) {
                continue;
            }
            if node.leaf {
                let start = node.left as usize;
                let count = node.right as usize;
                for k in 0..count {
                    let ti = self.leaf_tris[start + k];
                    if !f(ti, self.triangle(ti)) {
                        return;
                    }
                }
            } else {
                stack.push(node.left);
                stack.push(node.right);
            }
        }
    }

    /// Рейкаст по сетке (двусторонние треугольники) → (t, нормаль).
    /// Отсечение узлов по AABB-рейкасту с текущим best.
    pub fn ray_cast(&self, origin: Vec3, dir: Vec3, max_t: f32) -> Option<(f32, Vec3)> {
        if self.root == u32::MAX {
            return None;
        }
        let mut best: Option<(f32, Vec3)> = None;
        let mut limit = max_t;
        // split_node halves a u32-indexed triangle set at every level.
        let mut stack = [0; u32::BITS as usize + 1];
        stack[0] = self.root;
        let mut pending = 1;
        while pending != 0 {
            pending -= 1;
            let ni = stack[pending];
            let node = &self.nodes[ni as usize];
            if !ray_hits_aabb(origin, dir, &node.bounds, limit) {
                continue;
            }
            if node.leaf {
                let start = node.left as usize;
                let count = node.right as usize;
                for k in 0..count {
                    let ti = self.leaf_tris[start + k];
                    if let Some(t) = ray_triangle(origin, dir, self.triangle(ti), limit) {
                        let [a, b, c] = self.triangle(ti);
                        best = Some((t, (b - a).cross(c - a).normalize_or_zero()));
                        limit = t;
                    }
                }
            } else {
                stack[pending] = node.left;
                stack[pending + 1] = node.right;
                pending += 2;
            }
        }
        best
    }
}

/// Тримеш бокса (центр, полуразмеры): 8 вершин / 12 треугольников.
/// Хелпер для тестов и примеров (паритет с box_trimesh адаптера).
pub fn box_trimesh(center: [f32; 3], half: [f32; 3]) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    let [cx, cy, cz] = center;
    let [hx, hy, hz] = half;
    let verts = vec![
        Vec3::new(cx - hx, cy - hy, cz - hz),
        Vec3::new(cx + hx, cy - hy, cz - hz),
        Vec3::new(cx + hx, cy + hy, cz - hz),
        Vec3::new(cx - hx, cy + hy, cz - hz),
        Vec3::new(cx - hx, cy - hy, cz + hz),
        Vec3::new(cx + hx, cy - hy, cz + hz),
        Vec3::new(cx + hx, cy + hy, cz + hz),
        Vec3::new(cx - hx, cy + hy, cz + hz),
    ];
    let indices = vec![
        [0, 2, 1],
        [0, 3, 2],
        [4, 5, 6],
        [4, 6, 7],
        [0, 4, 7],
        [0, 7, 3],
        [1, 2, 6],
        [1, 6, 5],
        [0, 1, 5],
        [0, 5, 4],
        [3, 7, 6],
        [3, 6, 2],
    ];
    (verts, indices)
}

/// Низкополигональный прокси цилиндра (ось Y, крышки на ±half_height)
/// для narrow phase: пары «меш-конвекс» имеют маржу и edge-edge-контакты,
/// устойчивее общего GJK на плоских гранях. Обмотка наружу.
pub fn cylinder_trimesh(half_height: f32, radius: f32, sides: u32) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    let n = sides.max(3) as usize;
    let mut verts = Vec::with_capacity(2 * n + 2);
    // Вершины 0..n — нижнее кольцо (y = −hh), n..2n — верхнее.
    for &y in &[-half_height, half_height] {
        for i in 0..n {
            let t = 2.0 * std::f32::consts::PI * i as f32 / n as f32;
            verts.push(Vec3::new(radius * t.cos(), y, radius * t.sin()));
        }
    }
    let cb = verts.len() as u32; // центр нижней крышки
    verts.push(Vec3::new(0.0, -half_height, 0.0));
    let ct = verts.len() as u32; // центр верхней крышки
    verts.push(Vec3::new(0.0, half_height, 0.0));
    let mut tris = Vec::with_capacity(4 * n);
    for i in 0..n {
        let j = (i + 1) % n;
        let (b_i, b_j, t_i, t_j) = (i as u32, j as u32, (i + n) as u32, (j + n) as u32);
        // Бок: нормаль наружу (окружность обходится против часовой сверху).
        tris.push([b_i, t_i, t_j]);
        tris.push([b_i, t_j, b_j]);
        // Крышки-веера.
        tris.push([cb, b_j, b_i]);
        tris.push([ct, t_i, t_j]);
    }
    (verts, tris)
}

/// Низкополигональный прокси конуса (apex в +half_height, базовый круг
/// radius в −half_height) — см. cylinder_trimesh.
pub fn cone_trimesh(half_height: f32, radius: f32, sides: u32) -> (Vec<Vec3>, Vec<[u32; 3]>) {
    let n = sides.max(3) as usize;
    let mut verts = Vec::with_capacity(n + 2);
    for i in 0..n {
        let t = 2.0 * std::f32::consts::PI * i as f32 / n as f32;
        verts.push(Vec3::new(radius * t.cos(), -half_height, radius * t.sin()));
    }
    let apex = verts.len() as u32;
    verts.push(Vec3::new(0.0, half_height, 0.0));
    let cb = verts.len() as u32;
    verts.push(Vec3::new(0.0, -half_height, 0.0));
    let mut tris = Vec::with_capacity(2 * n);
    for i in 0..n {
        let j = (i + 1) % n;
        let (b_i, b_j) = (i as u32, j as u32);
        tris.push([b_i, apex, b_j]);
        tris.push([cb, b_j, b_i]);
    }
    (verts, tris)
}

/// Рейкаст против AABB (slab, от 0 до max_t). Изнутри — true.
pub fn ray_hits_aabb(origin: Vec3, dir: Vec3, aabb: &Aabb, max_t: f32) -> bool {
    if aabb.contains_point(origin) {
        return true;
    }
    let mut t_min = 0.0f32;
    let mut t_max = max_t;
    for axis in 0..3 {
        let (o, d) = (origin[axis], dir[axis]);
        if d.abs() < 1e-12 {
            if o < aabb.min[axis] || o > aabb.max[axis] {
                return false;
            }
        } else {
            let inv = 1.0 / d;
            let mut t1 = (aabb.min[axis] - o) * inv;
            let mut t2 = (aabb.max[axis] - o) * inv;
            if t1 > t2 {
                std::mem::swap(&mut t1, &mut t2);
            }
            t_min = t_min.max(t1);
            t_max = t_max.min(t2);
            if t_min > t_max {
                return false;
            }
        }
    }
    true
}

/// Möller–Trumbore, двусторонний, с ограничением t ≤ max_t.
pub fn ray_triangle(origin: Vec3, dir: Vec3, tri: [Vec3; 3], max_t: f32) -> Option<f32> {
    let [a, b, c] = tri;
    let e1 = b - a;
    let e2 = c - a;
    let p = dir.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv_det = 1.0 / det;
    let tvec = origin - a;
    let u = tvec.dot(p) * inv_det;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = tvec.cross(e1);
    let v = dir.dot(q) * inv_det;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = e2.dot(q) * inv_det;
    (t >= 0.0 && t <= max_t).then_some(t)
}

/// Ближайшая точка треугольника к точке (Ericson, RTCD 5.1.5).
pub fn closest_point_triangle(p: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Vec3 {
    let ab = b - a;
    let ac = c - a;
    let ap = p - a;
    let d1 = ab.dot(ap);
    let d2 = ac.dot(ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }

    let bp = p - b;
    let d3 = ab.dot(bp);
    let d4 = ac.dot(bp);
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }

    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return a + ab * v;
    }

    let cp = p - c;
    let d5 = ab.dot(cp);
    let d6 = ac.dot(cp);
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }

    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return a + ac * w;
    }

    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return b + (c - b) * w;
    }

    let denom = 1.0 / (va + vb + vc);
    let v = vb * denom;
    let w = vc * denom;
    a + ab * v + ac * w
}

/// Ближайшие точки отрезка (p1,q1) и треугольника (a,b,c).
/// Точная версия: ближайшая пара выпуклых множеств достигается на парах
/// признаков — кандидаты: оба конца сегмента против треугольника и
/// отрезок против каждого из трёх рёбер. Минимум по 5 кандидатам точен.
/// Возвращает (точка на сегменте, точка на треугольнике).
pub fn closest_point_segment_triangle(
    p1: Vec3,
    q1: Vec3,
    a: Vec3,
    b: Vec3,
    c: Vec3,
) -> (Vec3, Vec3) {
    let mut best_s = p1;
    let mut best_t = a;
    let mut best_d2 = f32::INFINITY;
    let mut consider = |s: Vec3, t: Vec3| {
        let d2 = (s - t).length_squared();
        if d2 < best_d2 {
            best_d2 = d2;
            best_s = s;
            best_t = t;
        }
    };
    consider(p1, closest_point_triangle(p1, a, b, c));
    consider(q1, closest_point_triangle(q1, a, b, c));
    for (e0, e1) in [(a, b), (b, c), (c, a)] {
        let (s, t) = closest_point_segment_segment(p1, q1, e0, e1);
        consider(s, t);
    }
    (best_s, best_t)
}

/// Ближайшие точки двух отрезков (Ericson, RTCD 5.1.9).
pub fn closest_point_segment_segment(p1: Vec3, q1: Vec3, p2: Vec3, q2: Vec3) -> (Vec3, Vec3) {
    let d1 = q1 - p1;
    let d2 = q2 - p2;
    let r = p1 - p2;
    let a = d1.dot(d1);
    let e = d2.dot(d2);
    let f = d2.dot(r);
    let (mut s, mut t);
    if a <= f32::EPSILON && e <= f32::EPSILON {
        return (p1, p2);
    }
    if a <= f32::EPSILON {
        s = 0.0;
        t = (f / e).clamp(0.0, 1.0);
    } else {
        let c = d1.dot(r);
        if e <= f32::EPSILON {
            t = 0.0;
            s = (-c / a).clamp(0.0, 1.0);
        } else {
            let b = d1.dot(d2);
            let denom = a * e - b * b;
            s = if denom > f32::EPSILON {
                ((b * f - c * e) / denom).clamp(0.0, 1.0)
            } else {
                0.0
            };
            t = (b * s + f) / e;
            if t < 0.0 {
                t = 0.0;
                s = (-c / a).clamp(0.0, 1.0);
            } else if t > 1.0 {
                t = 1.0;
                s = ((b - c) / a).clamp(0.0, 1.0);
            }
        }
    }
    (p1 + d1 * s, p2 + d2 * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Куб 2×2×2 из 12 треугольников (центр origin, полуразмер 1).
    pub fn unit_cube_tris() -> (Vec<Vec3>, Vec<[u32; 3]>) {
        let v = vec![
            Vec3::new(-1.0, -1.0, -1.0),
            Vec3::new(1.0, -1.0, -1.0),
            Vec3::new(1.0, 1.0, -1.0),
            Vec3::new(-1.0, 1.0, -1.0),
            Vec3::new(-1.0, -1.0, 1.0),
            Vec3::new(1.0, -1.0, 1.0),
            Vec3::new(1.0, 1.0, 1.0),
            Vec3::new(-1.0, 1.0, 1.0),
        ];
        let i = vec![
            [0, 2, 1],
            [0, 3, 2],
            [4, 5, 6],
            [4, 6, 7],
            [0, 4, 7],
            [0, 7, 3],
            [1, 2, 6],
            [1, 6, 5],
            [0, 1, 5],
            [0, 5, 4],
            [3, 7, 6],
            [3, 6, 2],
        ];
        (v, i)
    }

    #[test]
    fn bvh_ray_hits_cube() {
        let (v, i) = unit_cube_tris();
        let mesh = TriMesh::new(v, i);
        // Вниз сверху: верх куба на y=1 → t = 5-1 = 4.
        let (t, n) = mesh
            .ray_cast(Vec3::new(0.0, 5.0, 0.0), -Vec3::Y, 100.0)
            .expect("луч бьёт куб");
        assert!((t - 4.0).abs() < 1e-4, "t={t}");
        assert!(n.y.abs() > 0.9, "нормаль вверх/вниз: {n:?}");
        assert!(mesh
            .ray_cast(Vec3::new(5.0, 5.0, 0.0), -Vec3::Y, 100.0)
            .is_none());
    }

    #[test]
    fn empty_mesh_collides_with_nothing() {
        let mesh = TriMesh::new(Vec::new(), Vec::new());
        assert!(mesh.ray_cast(Vec3::ZERO, Vec3::X, 10.0).is_none());
        let mut visited = 0;
        mesh.for_each_triangle_overlapping(
            &Aabb::new(Vec3::splat(-9.0), Vec3::splat(9.0)),
            |_, _| {
                visited += 1;
                true
            },
        );
        assert_eq!(visited, 0);
    }

    #[test]
    fn closest_point_triangle_regions() {
        let a = Vec3::new(0.0, 0.0, 0.0);
        let b = Vec3::new(1.0, 0.0, 0.0);
        let c = Vec3::new(0.0, 1.0, 0.0);
        // Над центром грани — проекция внутри.
        let p = closest_point_triangle(Vec3::new(0.25, 0.25, 1.0), a, b, c);
        assert!((p - Vec3::new(0.25, 0.25, 0.0)).length() < 1e-5);
        // За вершиной a.
        let p = closest_point_triangle(Vec3::new(-1.0, -1.0, 0.0), a, b, c);
        assert!((p - a).length() < 1e-5);
    }
}
