//! Формы коллайдеров: примитивы, выпуклые оболочки, compound, тримеш.
//!
//! Форма хранится в ЛОКАЛИ тела; масштаб ноды запекается в размеры адаптером
//! (как rapier-версия: rapier масштаб не хранил). Порт по мотивам
//! Jolt Shape/GetLocalBounds/Support/MassProperties.

use std::sync::{Arc, OnceLock};

use glam::{Quat, Vec3};

use crate::math::{
    box_inertia, capsule_inertia, cone_inertia, cylinder_inertia, sphere_inertia, Aabb,
};
use crate::mesh::TriMesh;

/// Дочерняя форма compound (трансформ в локале родителя).
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct CompoundChild {
    pub rotation: Quat,
    pub translation: Vec3,
    pub shape: Shape,
}

/// Форма коллайдера.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub enum Shape {
    Sphere {
        radius: f32,
    },
    Box {
        half: Vec3,
    },
    /// Сегмент ±half_height вдоль локальной Y + радиус.
    Capsule {
        half_height: f32,
        radius: f32,
    },
    /// Сплошной цилиндр: крышки на y = ±half_height, радиус radius.
    Cylinder {
        half_height: f32,
        radius: f32,
    },
    /// Сплошной конус: apex в +half_height, базовый круг radius в
    /// −half_height. CoM смещён к базе (учтён в cone_inertia).
    Cone {
        half_height: f32,
        radius: f32,
    },
    /// Выпуклая оболочка точек (Jolt ConvexHullShape).
    Hull {
        points: Vec<Vec3>,
        /// Ленивая геометрия граней для точного луча. Arc сохраняет кэш
        /// между копиями Shape и гарантирует безопасную публикацию в MT.
        #[serde(skip)]
        faces: Arc<OnceLock<Option<Vec<[usize; 3]>>>>,
    },
    /// Набор форм с локальными трансформами (блок COLS .gem).
    Compound {
        children: Vec<CompoundChild>,
    },
    /// Точная треугольная сетка со своим BVH (Jolt MeshShape).
    Mesh {
        mesh: Arc<TriMesh>,
    },
}

/// Масса и диагональ тензора инерции (в локале формы).
#[derive(Clone, Copy, Debug)]
pub struct MassProperties {
    pub mass: f32,
    /// Диагональ I = (Ixx, Iyy, Izz), локальные оси формы.
    pub inertia: Vec3,
}

impl Shape {
    /// Построить Hull с удалением внутренних/повторяющихся точек.
    /// Удаляются только вершины, не входящие в геометрическую оболочку:
    /// shape остаётся консервативной по отношению к исходным точкам.
    pub fn hull(mut points: Vec<Vec3>) -> Self {
        points.retain(|p| p.is_finite());
        if (4..=8192).contains(&points.len()) {
            if let Some(faces) = convex_hull_faces(&points) {
                let mut used = vec![false; points.len()];
                for [a, b, c] in faces {
                    used[a] = true;
                    used[b] = true;
                    used[c] = true;
                }
                let compact: Vec<Vec3> = points
                    .iter()
                    .enumerate()
                    .filter_map(|(i, p)| used[i].then_some(*p))
                    .collect();
                if compact.len() >= 4 {
                    points = compact;
                }
            }
        }
        Self::Hull {
            points,
            faces: Arc::new(OnceLock::new()),
        }
    }

    /// Консервативная Hull-аппроксимация с заданным бюджетом вершин.
    /// При превышении лимита строит внешний k-DOP по 6/14/26
    /// направлениям, а не отбрасывает экстремальные точки. Поэтому
    /// НИ ОДНА исходная точка не оказывается снаружи коллайдера.
    /// Требуется для сложной динамической геометрии, где support O(n)
    /// тормозил GJK/EPA. Лимит >= 48 даёт не более 48 вершин.
    pub fn hull_bounded(mut points: Vec<Vec3>, max_vertices: usize) -> Self {
        points.retain(|p| p.is_finite());
        let cap = max_vertices.max(8);
        if points.len() <= cap {
            return Self::hull(points);
        }
        let mut normals = vec![Vec3::X, -Vec3::X, Vec3::Y, -Vec3::Y, Vec3::Z, -Vec3::Z];
        if cap >= 24 {
            for x in [-1.0, 1.0] {
                for y in [-1.0, 1.0] {
                    for z in [-1.0, 1.0] {
                        normals.push(Vec3::new(x, y, z).normalize());
                    }
                }
            }
        }
        if cap >= 48 {
            for axis in 0..3 {
                for a in [-1.0, 1.0] {
                    for b in [-1.0, 1.0] {
                        let n = match axis {
                            0 => Vec3::new(0.0, a, b),
                            1 => Vec3::new(a, 0.0, b),
                            _ => Vec3::new(a, b, 0.0),
                        };
                        normals.push(n.normalize());
                    }
                }
            }
        }
        if points.is_empty() {
            return Self::hull(points);
        }
        let limits: Vec<f32> = normals
            .iter()
            .map(|&n| {
                points
                    .iter()
                    .fold(f32::NEG_INFINITY, |m, p| m.max(n.dot(*p)))
            })
            .collect();
        let size = points.iter().fold(Aabb::invalid(), |mut bounds, p| {
            bounds.include_point(*p);
            bounds
        });
        let eps = size.size().max_element().max(1.0) * 1e-5;
        let mut outer = Vec::new();
        for i in 0..normals.len() {
            let n1 = normals[i];
            for j in i + 1..normals.len() {
                let n2 = normals[j];
                for k in j + 1..normals.len() {
                    let n3 = normals[k];
                    let denominator = n1.dot(n2.cross(n3));
                    if denominator.abs() < 1e-5 {
                        continue;
                    }
                    let p = (n2.cross(n3) * limits[i]
                        + n3.cross(n1) * limits[j]
                        + n1.cross(n2) * limits[k])
                        / denominator;
                    if !p.is_finite() {
                        continue;
                    }
                    if normals
                        .iter()
                        .zip(&limits)
                        .any(|(&n, &limit)| n.dot(p) > limit + eps)
                    {
                        continue;
                    }
                    if !outer
                        .iter()
                        .any(|q: &Vec3| q.distance_squared(p) <= eps * eps)
                    {
                        outer.push(p);
                    }
                }
            }
        }
        if outer.len() < 4 {
            // Вырожденная плоская/линейная геометрия: гарантированная
            // внешняя оболочка (положительная толщина для solver).
            let min = size.min - Vec3::splat(eps);
            let max = size.max + Vec3::splat(eps);
            for x in [min.x, max.x] {
                for y in [min.y, max.y] {
                    for z in [min.z, max.z] {
                        outer.push(Vec3::new(x, y, z));
                    }
                }
            }
        }
        Self::hull(outer)
    }

    /// Ориентированные наружу треугольные грани convex hull.
    /// Возвращается кэш, которым уже пользуется точный hull raycast.
    pub fn hull_faces(&self) -> Option<&[[usize; 3]]> {
        let Shape::Hull { points, faces } = self else {
            return None;
        };
        faces
            .get_or_init(|| convex_hull_faces(points))
            .as_deref()
    }

    /// Убирает произвольную вложенность Compound один раз при
    /// создании физического тела; локальные трансформы композиционно
    /// переносятся в плоские листья. O(n), обход нерекурсивный.
    pub fn flatten_compound(self) -> Self {
        let children = match self {
            Shape::Compound { children } => children,
            other => return other,
        };
        let mut pending = Vec::with_capacity(children.len());
        for child in children.into_iter().rev() {
            pending.push((child.shape, child.translation, child.rotation));
        }
        let mut flattened = Vec::new();
        while let Some((shape, pos, rot)) = pending.pop() {
            match shape {
                Shape::Compound { children } => {
                    for child in children.into_iter().rev() {
                        pending.push((
                            child.shape,
                            pos + rot * child.translation,
                            rot * child.rotation,
                        ));
                    }
                }
                leaf => flattened.push(CompoundChild {
                    shape: leaf,
                    translation: pos,
                    rotation: rot,
                }),
            }
        }
        Shape::Compound {
            children: flattened,
        }
    }

    /// Форма выпуклая (поддерживает support-функцию для GJK).
    pub fn is_convex(&self) -> bool {
        matches!(
            self,
            Shape::Sphere { .. }
                | Shape::Box { .. }
                | Shape::Capsule { .. }
                | Shape::Cylinder { .. }
                | Shape::Cone { .. }
                | Shape::Hull { .. }
        )
    }

    /// Точка опоры в направлении dir (ЛОКАЛЬНАЯ система, |dir| не важен).
    /// Пустое направление (ноль) — любая точка поверхности.
    pub fn support(&self, dir: Vec3) -> Vec3 {
        match self {
            Shape::Sphere { radius } => dir.normalize_or_zero() * *radius,
            Shape::Box { half } => Vec3::new(
                if dir.x >= 0.0 { half.x } else { -half.x },
                if dir.y >= 0.0 { half.y } else { -half.y },
                if dir.z >= 0.0 { half.z } else { -half.z },
            ),
            Shape::Capsule {
                half_height,
                radius,
            } => {
                let seg = if dir.y >= 0.0 {
                    Vec3::new(0.0, *half_height, 0.0)
                } else {
                    Vec3::new(0.0, -*half_height, 0.0)
                };
                seg + dir.normalize_or_zero() * *radius
            }
            Shape::Cylinder {
                half_height,
                radius,
            } => {
                // Опора всегда на кромке крышки: радиальная составляющая
                // — по dir.xz, y — знак dir.y (при dir.xz = 0 — центр
                // крышки).
                let xz2 = dir.x * dir.x + dir.z * dir.z;
                let s = if xz2 > 1e-12 {
                    *radius / xz2.sqrt()
                } else {
                    0.0
                };
                Vec3::new(
                    dir.x * s,
                    if dir.y >= 0.0 {
                        *half_height
                    } else {
                        -*half_height
                    },
                    dir.z * s,
                )
            }
            Shape::Cone {
                half_height,
                radius,
            } => {
                // Apex (dot = hh·dy) против лучшей точки базовой
                // окружности (dot = r·|dir.xz| − hh·dy): выигрывает
                // apex при 2·hh·dy ≥ r·|dir.xz|.
                let xz = (dir.x * dir.x + dir.z * dir.z).sqrt();
                if 2.0 * *half_height * dir.y >= *radius * xz {
                    Vec3::new(0.0, *half_height, 0.0)
                } else if xz > 1e-12 {
                    let s = *radius / xz;
                    Vec3::new(dir.x * s, -*half_height, dir.z * s)
                } else {
                    Vec3::new(0.0, -*half_height, 0.0)
                }
            }
            Shape::Hull { points, .. } => {
                let mut best = Vec3::ZERO;
                let mut best_dot = f32::NEG_INFINITY;
                for &p in points {
                    let d = p.dot(dir);
                    if d > best_dot {
                        best_dot = d;
                        best = p;
                    }
                }
                best
            }
            // Невыпуклые формы через support не опрашиваются (только
            // примитивы по кускам — адаптер вызывает на детях).
            Shape::Compound { .. } | Shape::Mesh { .. } => Vec3::ZERO,
        }
    }

    /// Локальные границы формы (без запаса).
    pub fn local_bounds(&self) -> Aabb {
        match self {
            Shape::Sphere { radius } => Aabb::new(Vec3::splat(-*radius), Vec3::splat(*radius)),
            Shape::Box { half } => Aabb::new(-*half, *half),
            Shape::Capsule {
                half_height,
                radius,
            } => Aabb::new(
                Vec3::new(-*radius, -*half_height - *radius, -*radius),
                Vec3::new(*radius, *half_height + *radius, *radius),
            ),
            Shape::Cylinder {
                half_height,
                radius,
            }
            | Shape::Cone {
                half_height,
                radius,
            } => Aabb::new(
                Vec3::new(-*radius, -*half_height, -*radius),
                Vec3::new(*radius, *half_height, *radius),
            ),
            Shape::Hull { points, .. } => {
                let mut b = Aabb::invalid();
                for &p in points {
                    b.include_point(p);
                }
                b
            }
            Shape::Compound { children } => {
                let mut b = Aabb::invalid();
                for c in children {
                    b.include(
                        &c.shape
                            .local_bounds()
                            .transformed(c.rotation, c.translation),
                    );
                }
                b
            }
            Shape::Mesh { mesh } => mesh.bounds(),
        }
    }

    /// Масса и инерция при плотности density (hull — по локальному AABB,
    /// mesh — по локальному AABB: сетки почти всегда статичны).
    pub fn mass_properties(&self, density: f32) -> MassProperties {
        match self {
            Shape::Sphere { radius } => {
                let m = 4.0 / 3.0 * std::f32::consts::PI * radius.powi(3) * density;
                MassProperties {
                    mass: m,
                    inertia: sphere_inertia(*radius, m),
                }
            }
            Shape::Box { half } => {
                let m = 8.0 * half.x * half.y * half.z * density;
                MassProperties {
                    mass: m,
                    inertia: box_inertia(2.0 * *half, m),
                }
            }
            Shape::Capsule {
                half_height,
                radius,
            } => {
                let r2 = radius * radius;
                let h = 2.0 * half_height;
                let m = (std::f32::consts::PI * r2 * h
                    + 4.0 / 3.0 * std::f32::consts::PI * r2 * radius)
                    * density;
                MassProperties {
                    mass: m,
                    inertia: capsule_inertia(*half_height, *radius, m),
                }
            }
            Shape::Cylinder {
                half_height,
                radius,
            } => {
                let m = std::f32::consts::PI * radius * radius * 2.0 * half_height * density;
                MassProperties {
                    mass: m,
                    inertia: cylinder_inertia(*half_height, *radius, m),
                }
            }
            Shape::Cone {
                half_height,
                radius,
            } => {
                let m = std::f32::consts::PI * radius * radius * 2.0 * half_height * density / 3.0;
                MassProperties {
                    mass: m,
                    inertia: cone_inertia(*half_height, *radius, m),
                }
            }
            Shape::Hull { points, .. } => {
                if points.is_empty() {
                    return MassProperties {
                        mass: 0.0,
                        inertia: Vec3::ONE,
                    };
                }
                // Консервативная AABB-масса и инерция: стоимость формы
                // не зависит от числа вершин импортированного меша.
                let extents = self.local_bounds().half_extents() * 2.0;
                let extents = extents.max(Vec3::splat(1e-3));
                let mass = (extents.x * extents.y * extents.z * density).max(1e-3);
                MassProperties {
                    mass,
                    inertia: box_inertia(extents, mass).max(Vec3::splat(1e-6)),
                }
            }
            Shape::Compound { children } => {
                // Сумма детей с переносом оси (parallel axis theorem).
                let mut mass = 0.0;
                let mut inertia = Vec3::ZERO;
                for c in children {
                    let mp = c.shape.mass_properties(density);
                    mass += mp.mass;
                    let d = c.translation;
                    let d2 = d.length_squared();
                    inertia += Vec3::new(
                        mp.inertia.x + mp.mass * (d2 - d.x * d.x),
                        mp.inertia.y + mp.mass * (d2 - d.y * d.y),
                        mp.inertia.z + mp.mass * (d2 - d.z * d.z),
                    );
                }
                MassProperties {
                    mass,
                    inertia: inertia.max(Vec3::splat(1e-6)),
                }
            }
            Shape::Mesh { mesh } => {
                let b = mesh.bounds();
                let he = b.half_extents();
                let m = (8.0 * he.x * he.y * he.z * density).max(1e-3);
                MassProperties {
                    mass: m,
                    inertia: box_inertia(2.0 * he, m),
                }
            }
        }
    }

    /// Рейкаст в ЛОКАЛЬНОЙ системе формы: t ∈ [0, max_t] вдоль dir
    /// (|dir| = 1 не обязателен — методы сами решают уравнения).
    /// Внутри формы — Some(0.0) (Jolt возвращает 0).
    pub fn ray_cast_local(&self, origin: Vec3, dir: Vec3, max_t: f32) -> Option<f32> {
        match self {
            Shape::Sphere { radius } => {
                let r2 = radius * radius;
                if origin.length_squared() <= r2 {
                    return Some(0.0);
                }
                let b = origin.dot(dir);
                let c = origin.length_squared() - r2;
                let disc = b * b - dir.length_squared() * c;
                if disc < 0.0 {
                    return None;
                }
                let t = (-b - disc.sqrt()) / dir.length_squared();
                (t >= 0.0 && t <= max_t).then_some(t)
            }
            Shape::Box { half } => {
                // Slab-метод по трём осям.
                let mut t_min = 0.0f32;
                let mut t_max = max_t;
                for axis in 0..3 {
                    let (o, d, h) = (origin[axis], dir[axis], half[axis]);
                    if d.abs() < 1e-9 {
                        if o < -h || o > h {
                            return None;
                        }
                    } else {
                        let inv = 1.0 / d;
                        let (t1, t2) = ((-h - o) * inv, (h - o) * inv);
                        let (t1, t2) = if t1 <= t2 { (t1, t2) } else { (t2, t1) };
                        t_min = t_min.max(t1);
                        t_max = t_max.min(t2);
                        if t_min > t_max {
                            return None;
                        }
                    }
                }
                Some(t_min)
            }
            Shape::Cylinder {
                half_height,
                radius,
            } => {
                let hh = *half_height;
                let r2 = radius * radius;
                if origin.y.abs() <= hh && origin.x * origin.x + origin.z * origin.z <= r2 {
                    return Some(0.0);
                }
                let mut best: Option<f32> = None;
                let mut consider = |t: f32| {
                    if t >= 0.0 && t <= max_t && best.is_none_or(|b| t < b) {
                        best = Some(t);
                    }
                };
                // Боковая поверхность: бесконечный цилиндр в полосе |y| ≤ hh.
                let oxz2 = origin.x * origin.x + origin.z * origin.z;
                let dxz2 = dir.x * dir.x + dir.z * dir.z;
                let b = origin.x * dir.x + origin.z * dir.z;
                let disc = b * b - dxz2 * (oxz2 - r2);
                if disc >= 0.0 && dxz2 > 1e-12 {
                    let t = (-b - disc.sqrt()) / dxz2;
                    let y = origin.y + dir.y * t;
                    if y >= -hh && y <= hh {
                        consider(t);
                    }
                }
                // Крышки: плоскости y = ±hh.
                if dir.y.abs() > 1e-12 {
                    for sy in [hh, -hh] {
                        let t = (sy - origin.y) / dir.y;
                        let x = origin.x + dir.x * t;
                        let z = origin.z + dir.z * t;
                        if x * x + z * z <= r2 {
                            consider(t);
                        }
                    }
                }
                best
            }
            Shape::Cone {
                half_height,
                radius,
            } => {
                let hh = *half_height;
                // Радиус боковой поверхности на высоте y: ρ(y) = r·(hh−y)/(2hh).
                let rho = |y: f32| radius * (hh - y) / (2.0 * hh);
                if origin.y >= -hh
                    && origin.y <= hh
                    && origin.x * origin.x + origin.z * origin.z <= rho(origin.y) * rho(origin.y)
                {
                    return Some(0.0);
                }
                let mut best: Option<f32> = None;
                let mut consider = |t: f32| {
                    if t >= 0.0 && t <= max_t && best.is_none_or(|b| t < b) {
                        best = Some(t);
                    }
                };
                // База: плоскость y = −hh.
                if dir.y.abs() > 1e-12 {
                    let t = (-hh - origin.y) / dir.y;
                    let x = origin.x + dir.x * t;
                    let z = origin.z + dir.z * t;
                    if x * x + z * z <= radius * radius {
                        consider(t);
                    }
                }
                // Боковая: |oxz + t·dxz|² = ρ(y(t))² — квадратичное
                // (ρ линейна по y). a·t² + 2b·t + c0 = 0.
                let r2 = radius * radius;
                let k = r2 / (4.0 * hh * hh);
                let c = hh - origin.y;
                let oxz2 = origin.x * origin.x + origin.z * origin.z;
                let dxz2 = dir.x * dir.x + dir.z * dir.z;
                let a = dxz2 - k * dir.y * dir.y;
                let b = origin.x * dir.x + origin.z * dir.z + k * c * dir.y;
                let c0 = oxz2 - k * c * c;
                let disc = b * b - a * c0;
                if disc >= 0.0 && a.abs() > 1e-12 {
                    let sq = disc.sqrt();
                    for t in [(-b - sq) / a, (-b + sq) / a] {
                        let y = origin.y + dir.y * t;
                        if t >= 0.0 && y >= -hh && y <= hh {
                            consider(t);
                        }
                    }
                } else if disc >= 0.0 && b.abs() > 1e-12 {
                    // Вырождение в линейное (луч параллелен образующей).
                    let t = -c0 / (2.0 * b);
                    let y = origin.y + dir.y * t;
                    if t >= 0.0 && y >= -hh && y <= hh {
                        consider(t);
                    }
                }
                best
            }
            Shape::Capsule {
                half_height,
                radius,
            } => {
                let hh = *half_height;
                let r2 = radius * radius;
                // Точка внутри капсулы? (расстояние до сегмента ≤ r)
                let closest_seg = origin.clamp(Vec3::new(0.0, -hh, 0.0), Vec3::new(0.0, hh, 0.0));
                if (origin - closest_seg).length_squared() <= r2 {
                    return Some(0.0);
                }
                let mut best: Option<f32> = None;
                let mut consider = |t: f32| {
                    if t >= 0.0 && t <= max_t && best.is_none_or(|b| t < b) {
                        best = Some(t);
                    }
                };
                // Бесконечный цилиндр вокруг Y в полосе |y| ≤ hh.
                let oxz2 = origin.x * origin.x + origin.z * origin.z;
                let dxz2 = dir.x * dir.x + dir.z * dir.z;
                let b = origin.x * dir.x + origin.z * dir.z;
                let disc = b * b - dxz2 * (oxz2 - r2);
                if disc >= 0.0 && dxz2 > 1e-12 {
                    let t = (-b - disc.sqrt()) / dxz2;
                    let y = origin.y + dir.y * t;
                    if y >= -hh && y <= hh {
                        consider(t);
                    }
                }
                // Сферические колпачки.
                for sy in [-hh, hh] {
                    let so = origin - Vec3::new(0.0, sy, 0.0);
                    let bs = so.dot(dir);
                    let cs = so.length_squared() - r2;
                    let ds = bs * bs - dir.length_squared() * cs;
                    if ds >= 0.0 {
                        let t = (-bs - ds.sqrt()) / dir.length_squared();
                        let y = origin.y + dir.y * t;
                        if sy < 0.0 && y <= -hh || sy > 0.0 && y >= hh {
                            consider(t);
                        }
                    }
                }
                best
            }
            Shape::Hull { .. } => {
                // В2-5: точный convex-raycast через консервативное
                // GJK-продвижение (точка по лучу против оболочки) —
                // вместо v1-аппроксимации по локальному AABB.
                ray_cast_convex_support(self, origin, dir, max_t).map(|(t, _)| t)
            }
            Shape::Compound { children } => {
                let mut best: Option<f32> = None;
                for c in children {
                    let inv = c.rotation.inverse();
                    let lo = inv * (origin - c.translation);
                    let ld = inv * dir;
                    if let Some(t) = c.shape.ray_cast_local(lo, ld, max_t) {
                        if best.is_none_or(|b| t < b) {
                            best = Some(t);
                        }
                    }
                }
                best
            }
            Shape::Mesh { mesh } => mesh.ray_cast(origin, dir, max_t).map(|(t, _)| t),
        }
    }
}

/// Вычислить треугольные грани выпуклой оболочки из произвольного
/// набора точек. Инкрементальное построение: каждая видимая грань
/// удаляется, её граничные рёбра соединяются с новой вершиной.
/// Центр исходного тетраэдра всегда остаётся внутри оболочки и задаёт
/// правильную ориентацию нормалей даже при копланарных точках.
fn convex_hull_faces(points: &[Vec3]) -> Option<Vec<[usize; 3]>> {
    if points.len() < 4 || points.iter().any(|p| !p.is_finite()) {
        return None;
    }
    let p0 = points[0];
    let (i1, line2) = points
        .iter()
        .enumerate()
        .map(|(i, p)| (i, p.distance_squared(p0)))
        .max_by(|a, b| a.1.total_cmp(&b.1))?;
    if line2 < 1e-16 {
        return None;
    }
    let line = points[i1] - p0;
    let (i2, cross2) = points
        .iter()
        .enumerate()
        .map(|(i, p)| (i, line.cross(*p - p0).length_squared()))
        .max_by(|a, b| a.1.total_cmp(&b.1))?;
    let eps = line2.sqrt().max(1.0) * 1e-6;
    if cross2 <= line2 * eps * eps {
        return None;
    }
    let axis = line.cross(points[i2] - p0).normalize();
    let (i3, height) = points
        .iter()
        .enumerate()
        .map(|(i, p)| (i, axis.dot(*p - p0).abs()))
        .max_by(|a, b| a.1.total_cmp(&b.1))?;
    if height <= eps {
        return None;
    }
    let interior = (p0 + points[i1] + points[i2] + points[i3]) * 0.25;
    let mut faces = vec![[0, i1, i2], [0, i3, i1], [0, i2, i3], [i1, i3, i2]];
    for f in &mut faces {
        let n = (points[f[1]] - points[f[0]]).cross(points[f[2]] - points[f[0]]);
        if n.dot(interior - points[f[0]]) > 0.0 {
            f.swap(1, 2);
        }
    }

    for (i, p) in points.iter().enumerate() {
        if i == 0 || i == i1 || i == i2 || i == i3 {
            continue;
        }
        let mut horizon: Vec<(usize, usize)> = Vec::new();
        let mut kept = Vec::with_capacity(faces.len());
        for f in faces {
            let a = points[f[0]];
            let n = (points[f[1]] - a).cross(points[f[2]] - a);
            if n.dot(*p - a) <= eps * n.length() {
                kept.push(f);
                continue;
            }
            // Внутренние рёбра двух видимых граней взаимно уничтожаются.
            for (u, v) in [(f[0], f[1]), (f[1], f[2]), (f[2], f[0])] {
                if let Some(k) = horizon.iter().position(|&(x, y)| x == v && y == u) {
                    horizon.swap_remove(k);
                } else {
                    horizon.push((u, v));
                }
            }
        }
        for (u, v) in horizon {
            let mut f = [u, v, i];
            let n = (points[v] - points[u]).cross(*p - points[u]);
            if n.length_squared() <= eps.powi(4) {
                continue;
            }
            if n.dot(interior - points[u]) > 0.0 {
                f.swap(0, 1);
            }
            kept.push(f);
        }
        faces = kept;
    }
    Some(faces)
}

/// Точный луч по convex hull: пересечение всех ориентированных
/// полупространств оболочки (Cyrus–Beck). В отличие от conservative
/// GJK advancement не залипает на вершинах simplex в центре плоской
/// грани. t параметризован исходным dir, без скрытой нормализации.
fn ray_cast_convex_support(
    shape: &Shape,
    origin: Vec3,
    dir: Vec3,
    max_t: f32,
) -> Option<(f32, Vec3)> {
    let Shape::Hull { points, faces } = shape else {
        return None;
    };
    if dir.length_squared() < 1e-16 || max_t < 0.0 {
        return None;
    }
    let faces = faces.get_or_init(|| convex_hull_faces(points)).as_ref()?;
    let mut enter = 0.0_f32;
    let mut exit = max_t;
    let mut normal = -dir.normalize();
    let eps = shape.local_bounds().half_extents().max_element().max(1.0) * 1e-5;
    for face in faces {
        let a = points[face[0]];
        let raw_n = (points[face[1]] - a).cross(points[face[2]] - a);
        let len2 = raw_n.length_squared();
        if len2 < 1e-18 {
            continue;
        }
        let n = raw_n / len2.sqrt();
        let signed = n.dot(a - origin);
        let speed = n.dot(dir);
        if speed.abs() < 1e-10 {
            if signed < -eps {
                return None;
            }
            continue;
        }
        let t = signed / speed;
        if speed < 0.0 {
            if t > enter {
                enter = t;
                normal = n;
            }
        } else {
            exit = exit.min(t);
        }
        if enter > exit + eps {
            return None;
        }
    }
    (enter <= max_t && exit >= -eps).then_some((enter, normal))
}

/// Виджеты для ray_cast_shape: точная нормаль Hull.
impl Shape {
    /// Рейкаст с точной нормалью поверхности. Some только для форм, где
    /// нормаль достоверна (Hull — GJK-каст); иначе None — caller считает
    /// по геометрии как раньше.
    pub fn ray_cast_local_exact(&self, origin: Vec3, dir: Vec3, max_t: f32) -> Option<(f32, Vec3)> {
        match self {
            Shape::Hull { .. } => ray_cast_convex_support(self, origin, dir, max_t),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn support_box() {
        let b = Shape::Box {
            half: Vec3::new(1.0, 2.0, 3.0),
        };
        assert_eq!(
            b.support(Vec3::new(1.0, -1.0, 0.5)),
            Vec3::new(1.0, -2.0, 3.0)
        );
        assert_eq!(
            b.support(Vec3::new(-1.0, 1.0, -1.0)),
            Vec3::new(-1.0, 2.0, -3.0)
        );
    }

    #[test]
    fn hull_raycast_exact_normal() {
        // Тетраэдр-оболочка: рейкаст бьёт в грань — t и нормаль точные
        // (v1 давал AABB-аппроксимацию). Грань против вершины
        // (1,−1,−1): плоскость −x+y+z=1, наружная нормаль (−1,1,1)/√3.
        let hull = Shape::hull(vec![
            Vec3::new(1.0, 1.0, 1.0),
            Vec3::new(1.0, -1.0, -1.0),
            Vec3::new(-1.0, 1.0, -1.0),
            Vec3::new(-1.0, -1.0, 1.0),
        ]);
        // Луч вдоль −Y в точку (0.3, 5, 0.1): пересекает СНАЧАЛА грань
        // x+y−z=1 → y = 1 − 0.3 + 0.1 = 0.8 → t = 4.2. Нормаль
        // грани (1,1,−1)/√3.
        let hit = hull
            .ray_cast_local_exact(Vec3::new(0.3, 5.0, 0.1), Vec3::NEG_Y, 10.0)
            .expect("GJK-каст бьёт оболочку");
        assert!((hit.0 - 4.2).abs() < 1e-2, "t точный: {}", hit.0);
        let n = hit.1.normalize();
        let want = Vec3::new(1.0, 1.0, -1.0).normalize();
        assert!((n - want).length() < 0.05, "нормаль грани (не AABB): {n:?}");
    }

    #[test]
    fn bounded_hull_is_conservative_and_respects_vertex_budget() {
        let mut points = Vec::new();
        for lat in 0..30 {
            for lon in 0..30 {
                let phi = std::f32::consts::PI * (lat as f32 + 0.5) / 30.0;
                let theta = std::f32::consts::TAU * lon as f32 / 30.0;
                points.push(Vec3::new(
                    phi.sin() * theta.cos(),
                    phi.cos(),
                    phi.sin() * theta.sin(),
                ));
            }
        }
        let hull = Shape::hull_bounded(points.clone(), 64);
        let Shape::Hull {
            points: vertices, ..
        } = hull
        else {
            panic!("hull expected");
        };
        assert!(vertices.len() <= 64, "hull budget: {}", vertices.len());
        let faces = convex_hull_faces(&vertices).expect("3D outer hull");
        for p in points {
            for face in &faces {
                let a = vertices[face[0]];
                let n = (vertices[face[1]] - a).cross(vertices[face[2]] - a);
                assert!(
                    n.dot(p - a) <= 1e-4 * n.length().max(1.0),
                    "original point {p:?} outside conservative hull"
                );
            }
        }
    }

    #[test]
    fn nested_compound_flattens_without_losing_transform() {
        let inner = Shape::Compound {
            children: vec![CompoundChild {
                shape: Shape::Sphere { radius: 0.5 },
                translation: Vec3::X,
                rotation: Quat::IDENTITY,
            }],
        };
        let outer = Shape::Compound {
            children: vec![CompoundChild {
                shape: inner,
                translation: Vec3::new(0.0, 3.0, 0.0),
                rotation: Quat::from_rotation_z(std::f32::consts::FRAC_PI_2),
            }],
        };
        let flat = outer.flatten_compound();
        let Shape::Compound { children } = flat else {
            panic!("compound expected");
        };
        assert_eq!(children.len(), 1);
        assert!(children[0].translation.distance(Vec3::new(0.0, 4.0, 0.0)) < 1e-5);
        assert!(matches!(&children[0].shape, Shape::Sphere { .. }));
    }

    #[test]
    fn hull_raycast_flat_face_center_edges_and_misses() {
        let mut points = Vec::new();
        for x in [-1.0, 1.0] {
            for y in [-1.0, 1.0] {
                for z in [-1.0, 1.0] {
                    points.push(Vec3::new(x, y, z));
                }
            }
        }
        // Точки внутри не меняют геометрию оболочки.
        points.extend([Vec3::ZERO, Vec3::new(0.0, 1.0, 0.0)]);
        let hull = Shape::hull(points);
        for x in [0.0, 0.3, 0.99, 1.0] {
            let (t, n) = hull
                .ray_cast_local_exact(Vec3::new(x, 5.0, 0.0), Vec3::NEG_Y, 10.0)
                .expect("плоская грань, включая ребро, пересекается");
            assert!((t - 4.0).abs() < 1e-4, "x={x}: t={t}");
            assert!(n.dot(Vec3::Y) > 0.99, "x={x}: n={n:?}");
        }
        assert!(hull
            .ray_cast_local_exact(Vec3::new(1.1, 5.0, 0.0), Vec3::NEG_Y, 10.0)
            .is_none());
        assert_eq!(hull.ray_cast_local(Vec3::ZERO, Vec3::Y, 10.0), Some(0.0),);
        assert_eq!(
            hull.ray_cast_local(Vec3::new(0.0, 5.0, 0.0), -2.0 * Vec3::Y, 10.0),
            Some(2.0),
            "ненормализованный луч сохраняет t",
        );
        assert!(hull
            .ray_cast_local(Vec3::new(0.0, 5.0, 0.0), Vec3::NEG_Y, 3.9)
            .is_none());
    }

    #[test]
    fn support_capsule_picks_segment_end() {
        let c = Shape::Capsule {
            half_height: 0.5,
            radius: 0.4,
        };
        let up = c.support(Vec3::Y);
        assert!((up.y - 0.9).abs() < 1e-5);
        let down = c.support(-Vec3::Y);
        assert!((down.y + 0.9).abs() < 1e-5);
    }

    #[test]
    fn ray_box_hits_front_face() {
        let b = Shape::Box {
            half: Vec3::splat(0.5),
        };
        let t = b
            .ray_cast_local(Vec3::new(0.0, 0.0, 5.0), -Vec3::Z, 100.0)
            .expect("луч в бокс бьёт");
        assert!((t - 4.5).abs() < 1e-5);
        assert!(b
            .ray_cast_local(Vec3::new(0.0, 5.0, 0.0), -Vec3::Z, 100.0)
            .is_none());
    }

    #[test]
    fn ray_sphere_and_capsule() {
        let s = Shape::Sphere { radius: 0.5 };
        let t = s
            .ray_cast_local(Vec3::new(0.0, 0.0, 3.0), -Vec3::Z, 100.0)
            .expect("луч в сферу");
        assert!((t - 2.5).abs() < 1e-4);
        let c = Shape::Capsule {
            half_height: 0.5,
            radius: 0.4,
        };
        let t = c
            .ray_cast_local(Vec3::new(0.4, 0.0, 3.0), -Vec3::Z, 100.0)
            .expect("луч в капсулу");
        // Попадаем в цилиндрическую часть: |o.xz| = 0.4 = r → t = 3.0.
        assert!((t - 3.0).abs() < 1e-3, "t={t}");
    }

    #[test]
    fn support_cylinder_rim_and_caps() {
        let c = Shape::Cylinder {
            half_height: 0.5,
            radius: 0.4,
        };
        // Вдоль оси — центр крышки.
        assert_eq!(c.support(Vec3::Y), Vec3::new(0.0, 0.5, 0.0));
        assert_eq!(c.support(-Vec3::Y), Vec3::new(0.0, -0.5, 0.0));
        // Радиально — кромка крышки (y берёт знак dir.y, при 0 — +).
        let p = c.support(Vec3::new(1.0, -1.0, 0.0));
        assert!((p.x - 0.4).abs() < 1e-5 && (p.y + 0.5).abs() < 1e-5 && p.z.abs() < 1e-5);
        // Диагональ в XZ: радиальная составляющая нормирована.
        let p = c.support(Vec3::new(3.0, 0.0, 4.0));
        let len = (p.x * p.x + p.z * p.z).sqrt();
        assert!((len - 0.4).abs() < 1e-5, "rim: {p:?}");
    }

    #[test]
    fn support_cone_apex_vs_base() {
        let cone = Shape::Cone {
            half_height: 1.0,
            radius: 1.0,
        };
        // Вверх — apex.
        assert_eq!(cone.support(Vec3::Y), Vec3::new(0.0, 1.0, 0.0));
        // Вниз — центр базы.
        assert_eq!(cone.support(-Vec3::Y), Vec3::new(0.0, -1.0, 0.0));
        // Горизонтально — окружность базы.
        let p = cone.support(Vec3::X);
        assert!((p.x - 1.0).abs() < 1e-5 && (p.y + 1.0).abs() < 1e-5);
        // Почти вертикально вверх — всё ещё apex (граница 2·hh·dy = r·|xz|).
        let p = cone.support(Vec3::new(1.0, 10.0, 0.0));
        assert!((p.y - 1.0).abs() < 1e-5, "apex: {p:?}");
        // Наклон сильнее образующей — базовая окружность.
        let p = cone.support(Vec3::new(10.0, 1.0, 0.0));
        assert!(
            (p.y + 1.0).abs() < 1e-5 && (p.x - 1.0).abs() < 1e-5,
            "base rim: {p:?}"
        );
    }

    #[test]
    fn mass_properties_cylinder_and_cone() {
        let c = Shape::Cylinder {
            half_height: 0.5,
            radius: 0.5,
        };
        let mp = c.mass_properties(1.0);
        // m = π·0.25·1 ≈ 0.7854; Iyy = ½mr² ≈ 0.0982; Ixx = m(3r²+h²)/12 ≈ 0.1145.
        assert!((mp.mass - 0.7854).abs() < 1e-3, "m={}", mp.mass);
        assert!((mp.inertia.y - 0.0982).abs() < 1e-3, "iyy={}", mp.inertia.y);
        assert!((mp.inertia.x - 0.1145).abs() < 1e-3, "ixx={}", mp.inertia.x);
        assert!((mp.inertia.x - mp.inertia.z).abs() < 1e-6);
        let cone = Shape::Cone {
            half_height: 0.5,
            radius: 0.5,
        };
        let mp = cone.mass_properties(1.0);
        // m = π·0.25·1/3 ≈ 0.2618; Iyy = 0.3·m·r² ≈ 0.0196;
        // Ixx = 0.15·m·r² + 0.4·m·hh² ≈ 0.0360.
        assert!((mp.mass - 0.2618).abs() < 1e-3, "m={}", mp.mass);
        assert!((mp.inertia.y - 0.0196).abs() < 1e-3, "iyy={}", mp.inertia.y);
        assert!((mp.inertia.x - 0.0360).abs() < 1e-3, "ixx={}", mp.inertia.x);
    }

    #[test]
    fn ray_cylinder_side_and_caps() {
        let c = Shape::Cylinder {
            half_height: 0.5,
            radius: 0.5,
        };
        // В крышку сверху: t = 5 − 0.5 = 4.5.
        let t = c
            .ray_cast_local(Vec3::new(0.0, 5.0, 0.0), -Vec3::Y, 100.0)
            .expect("луч в крышку");
        assert!((t - 4.5).abs() < 1e-4, "t={t}");
        // В бок сбоку: t = 2 − 0.5 = 1.5.
        let t = c
            .ray_cast_local(Vec3::new(2.0, 0.0, 0.0), -Vec3::X, 100.0)
            .expect("луч в бок");
        assert!((t - 1.5).abs() < 1e-4, "t={t}");
        // Мимо (выше крышки).
        assert!(c
            .ray_cast_local(Vec3::new(2.0, 5.0, 0.0), -Vec3::X, 100.0)
            .is_none());
        // Изнутри — 0.
        assert_eq!(c.ray_cast_local(Vec3::ZERO, Vec3::X, 100.0), Some(0.0));
    }

    #[test]
    fn ray_cone_side_base_apex() {
        let cone = Shape::Cone {
            half_height: 1.0,
            radius: 1.0,
        };
        // Сверху в apex: t = 5 − 1 = 4.
        let t = cone
            .ray_cast_local(Vec3::new(0.0, 5.0, 0.0), -Vec3::Y, 100.0)
            .expect("луч в apex");
        assert!((t - 4.0).abs() < 1e-4, "t={t}");
        // Снизу в базу: t = 5 − 1 = 4.
        let t = cone
            .ray_cast_local(Vec3::new(0.0, -5.0, 0.0), Vec3::Y, 100.0)
            .expect("луч в базу");
        assert!((t - 4.0).abs() < 1e-4, "t={t}");
        // В бок: ρ(0) = 0.5 → t = 2 − 0.5 = 1.5.
        let t = cone
            .ray_cast_local(Vec3::new(2.0, 0.0, 0.0), -Vec3::X, 100.0)
            .expect("луч в бок");
        assert!((t - 1.5).abs() < 1e-4, "t={t}");
        // Мимо базы (радиус базы 1, стреляем с x=2).
        assert!(cone
            .ray_cast_local(Vec3::new(2.0, -5.0, 0.0), Vec3::Y, 100.0)
            .is_none());
    }

    #[test]
    fn mass_properties_box_and_sphere() {
        let b = Shape::Box {
            half: Vec3::splat(0.5),
        };
        let mp = b.mass_properties(1.0);
        assert!((mp.mass - 1.0).abs() < 1e-5);
        assert!((mp.inertia.x - 1.0 / 6.0).abs() < 1e-4);
        let s = Shape::Sphere { radius: 1.0 };
        let mp = s.mass_properties(1.0);
        assert!((mp.mass - 4.18879).abs() < 1e-3);
    }
}
