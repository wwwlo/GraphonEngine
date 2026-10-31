//! Формы коллайдеров: примитивы, выпуклые оболочки, compound, тримеш.
//!
//! Форма хранится в ЛОКАЛИ тела; масштаб ноды запекается в размеры адаптером
//! (как rapier-версия: rapier масштаб не хранил). Порт по мотивам
//! Jolt Shape/GetLocalBounds/Support/MassProperties.

use std::sync::Arc;

use glam::{Quat, Vec3};

use crate::math::{box_inertia, capsule_inertia, sphere_inertia, Aabb};
use crate::mesh::TriMesh;

/// Дочерняя форма compound (трансформ в локале родителя).
#[derive(Clone)]
pub struct CompoundChild {
    pub rotation: Quat,
    pub translation: Vec3,
    pub shape: Shape,
}

/// Форма коллайдера.
#[derive(Clone)]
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
    /// Выпуклая оболочка точек (Jolt ConvexHullShape).
    Hull {
        points: Vec<Vec3>,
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
    /// Форма выпуклая (поддерживает support-функцию для GJK).
    pub fn is_convex(&self) -> bool {
        matches!(
            self,
            Shape::Sphere { .. } | Shape::Box { .. } | Shape::Capsule { .. } | Shape::Hull { .. }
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
            Shape::Hull { points } => {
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
            Shape::Hull { points } => {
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

    /// Масса и инерция при плотности density (hull — по облаку точек,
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
            Shape::Hull { points } => {
                if points.is_empty() {
                    return MassProperties {
                        mass: 0.0,
                        inertia: Vec3::ONE,
                    };
                }
                // Приближение: масса поровну по точкам, инерция как у
                // системы материальных точек (CoM — центроид).
                let mut centroid = Vec3::ZERO;
                for &p in points {
                    centroid += p;
                }
                centroid /= points.len() as f32;
                let m = points.len() as f32 * density;
                let mut i = Vec3::ZERO;
                for &p in points {
                    let d = p - centroid;
                    let l2 = d.length_squared();
                    i += Vec3::new(l2 - d.x * d.x, l2 - d.y * d.y, l2 - d.z * d.z);
                }
                MassProperties {
                    mass: m.max(1e-3),
                    inertia: (i * density).max(Vec3::splat(1e-6)),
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
                    if t >= 0.0 && t <= max_t && best.map_or(true, |b| t < b) {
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
                        if best.map_or(true, |b| t < b) {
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

/// Точный рейкаст по выпуклой форме с support-функцией (В2-5, для
/// Hull): консервативное продвижение — точка на луче против формы,
/// шаг = GJK-расстояние. Возвращает (t, нормаль поверхности). Начало
/// внутри формы: (0, −dir).
fn ray_cast_convex_support(
    shape: &Shape,
    origin: Vec3,
    dir: Vec3,
    max_t: f32,
) -> Option<(f32, Vec3)> {
    const MAX_ITER: usize = 24;
    const TOUCH: f32 = 1e-4;
    let dir = dir.normalize_or_zero();
    if dir.length_squared() < 1e-12 {
        return None;
    }
    let shape_support = |d: Vec3| shape.support(d);
    let mut traveled = 0.0f32;
    // Направление подхода с прошлой итерации — в точном касании
    // свидетельства GJK вырождаются (вершина/ребро), а направление
    // сходится к нормали поверхности.
    let mut last_dir: Option<Vec3> = None;
    for _ in 0..MAX_ITER {
        let p = origin + dir * traveled;
        let point_support = move |_: Vec3| p;
        match crate::gjk::gjk_closest(&shape_support, &point_support) {
            crate::gjk::GjkResult::Separated {
                point_a,
                point_b,
                distance,
            } => {
                if distance > 1e-6 {
                    last_dir = Some((point_a - point_b) / distance);
                }
                if distance <= TOUCH {
                    // Нормаль поверхности — от точки луча к форме
                    // (против направления); фолбэк — против луча.
                    let mut n = last_dir.unwrap_or(-dir);
                    if n.dot(dir) > 0.0 {
                        n = -n;
                    }
                    return Some((traveled, n));
                }
                if traveled + distance >= max_t {
                    return None;
                }
                traveled += distance;
            }
            crate::gjk::GjkResult::Intersecting => {
                // Точка внутри формы (старт внутри или сбой).
                return Some((traveled, -dir));
            }
        }
    }
    None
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
        let hull = Shape::Hull {
            points: vec![
                Vec3::new(1.0, 1.0, 1.0),
                Vec3::new(1.0, -1.0, -1.0),
                Vec3::new(-1.0, 1.0, -1.0),
                Vec3::new(-1.0, -1.0, 1.0),
            ],
        };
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
