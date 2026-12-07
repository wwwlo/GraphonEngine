//! Математические помощники ядра: AABB и операции, которых нет в glam.

use glam::{Mat3, Quat, Vec3};

/// Скаляр физики (Jolt Real) — f32.
pub type Real = f32;

/// Ось-выровненный бокс (Jolt Aabb): min/max по осям.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Aabb {
    pub min: Vec3,
    pub max: Vec3,
}

impl Aabb {
    pub const fn new(min: Vec3, max: Vec3) -> Self {
        Self { min, max }
    }

    /// «Пустой» бокс для инкрементальной сборки (как в Jolt: big/small).
    pub fn invalid() -> Self {
        Self {
            min: Vec3::splat(f32::MAX),
            max: Vec3::splat(f32::MIN),
        }
    }

    pub fn center(&self) -> Vec3 {
        (self.min + self.max) * 0.5
    }

    pub fn half_extents(&self) -> Vec3 {
        (self.max - self.min) * 0.5
    }

    pub fn size(&self) -> Vec3 {
        self.max - self.min
    }

    /// Поверхность (эвристика дерева: площадь граней).
    pub fn surface_area(&self) -> f32 {
        let s = self.size();
        2.0 * (s.x * s.y + s.y * s.z + s.z * s.x)
    }

    /// Объём.
    pub fn volume(&self) -> f32 {
        let s = self.size();
        s.x * s.y * s.z
    }

    /// Пересечение боксов (включая касание гранями).
    pub fn overlaps(&self, other: &Self) -> bool {
        self.min.x <= other.max.x
            && other.min.x <= self.max.x
            && self.min.y <= other.max.y
            && other.min.y <= self.max.y
            && self.min.z <= other.max.z
            && other.min.z <= self.max.z
    }

    /// Точка внутри (включая границы).
    pub fn contains_point(&self, p: Vec3) -> bool {
        p.x >= self.min.x
            && p.x <= self.max.x
            && p.y >= self.min.y
            && p.y <= self.max.y
            && p.z >= self.min.z
            && p.z <= self.max.z
    }

    /// Расширить себя другим боксом (инкрементальная сборка union).
    pub fn include(&mut self, other: &Self) {
        self.min = self.min.min(other.min);
        self.max = self.max.max(other.max);
    }

    pub fn include_point(&mut self, p: Vec3) {
        self.min = self.min.min(p);
        self.max = self.max.max(p);
    }

    pub fn union(a: &Self, b: &Self) -> Self {
        let mut r = *a;
        r.include(b);
        r
    }

    /// Расширение на поле по всем осям (предиктивные боксы движения).
    pub fn expanded(&self, margin: f32) -> Self {
        Self {
            min: self.min - Vec3::splat(margin),
            max: self.max + Vec3::splat(margin),
        }
    }

    pub fn translated(&self, v: Vec3) -> Self {
        Self {
            min: self.min + v,
            max: self.max + v,
        }
    }

    /// Ближайшая к точке точка бокса (кламп).
    pub fn closest_point(&self, p: Vec3) -> Vec3 {
        p.clamp(self.min, self.max)
    }

    /// Квадрат расстояния от точки до бокса.
    pub fn squared_distance_to_point(&self, p: Vec3) -> f32 {
        (p.clamp(self.min, self.max) - p).length_squared()
    }

    /// Мировой бокс формы: поворот 8 углов, перенос, запас.
    pub fn transformed(&self, rotation: Quat, translation: Vec3) -> Self {
        let c = self.center();
        let e = self.half_extents();
        let mut out = Aabb::invalid();
        // 8 углов локального бокса через центр/полуразмеры.
        for i in 0..8 {
            let corner = c + Vec3::new(
                if i & 1 == 0 { -e.x } else { e.x },
                if i & 2 == 0 { -e.y } else { e.y },
                if i & 4 == 0 { -e.z } else { e.z },
            );
            out.include_point(rotation * corner + translation);
        }
        out
    }
}

/// Кососимметричная матрица вектора (ω × r = skew(ω) · r).
pub fn skew(v: Vec3) -> Mat3 {
    Mat3::from_cols(
        Vec3::new(0.0, v.z, -v.y),
        Vec3::new(-v.z, 0.0, v.x),
        Vec3::new(v.y, -v.x, 0.0),
    )
}

/// Интеграция ориентации: q' = normalize(q + dt/2 · ωq ⊗ q).
/// Скалярная форма (не симплектическая) — точности f32 хватает на шаг 1/60.
pub fn integrate_rotation(q: Quat, w: Vec3, dt: f32) -> Quat {
    let half_dt = 0.5 * dt;
    let wq = Quat::from_xyzw(w.x, w.y, w.z, 0.0);
    let delta = wq * q;
    Quat::from_xyzw(
        q.x + delta.x * half_dt,
        q.y + delta.y * half_dt,
        q.z + delta.z * half_dt,
        q.w + delta.w * half_dt,
    )
    .normalize()
}

/// Диагональ тензора инерции бокса (полные размеры, масса m): (Ixx, Iyy, Izz).
pub fn box_inertia(full_extents: Vec3, mass: f32) -> Vec3 {
    let x2 = full_extents.x * full_extents.x;
    let y2 = full_extents.y * full_extents.y;
    let z2 = full_extents.z * full_extents.z;
    Vec3::new(
        mass * (y2 + z2) / 12.0,
        mass * (x2 + z2) / 12.0,
        mass * (x2 + y2) / 12.0,
    )
}

/// Диагональ тензора инерции сплошной сферы.
pub fn sphere_inertia(radius: f32, mass: f32) -> Vec3 {
    Vec3::splat(0.4 * mass * radius * radius)
}

/// Диагональ тензора инерции капсулы (сегмент ±half_height вдоль Y,
/// радиус r): цилиндр + две полусферы (Jolt использует точную формулу;
/// здесь стандартное приближение, для тел движка достаточно).
pub fn capsule_inertia(half_height: f32, radius: f32, mass: f32) -> Vec3 {
    let r2 = radius * radius;
    let h = 2.0 * half_height;
    let cyl_vol = std::f32::consts::PI * r2 * h;
    let sph_vol = 4.0 / 3.0 * std::f32::consts::PI * radius * r2;
    let total = cyl_vol + sph_vol;
    let m_cyl = mass * (cyl_vol / total);
    let m_sph = mass - m_cyl;
    let i_perp = m_cyl * (3.0 * r2 + h * h) / 12.0 + 0.4 * m_sph * r2;
    let i_axis = m_cyl * r2 * 0.5;
    Vec3::new(i_perp, i_axis, i_perp)
}

/// Диагональ тензора инерции сплошного цилиндра (ось Y, радиус r,
/// полная высота 2·half_height): точные формулы (цилиндр с крышками).
pub fn cylinder_inertia(half_height: f32, radius: f32, mass: f32) -> Vec3 {
    let r2 = radius * radius;
    let h = 2.0 * half_height;
    let i_axis = 0.5 * mass * r2;
    let i_perp = mass * (3.0 * r2 + h * h) / 12.0;
    Vec3::new(i_perp, i_axis, i_perp)
}

/// Диагональ тензора инерции сплошного конуса (apex в +half_height,
/// базовый круг radius в −half_height). Поперечная — об origin: CoM
/// смещён к базе на hh/2, добавка m·d² даёт (2/5)·m·hh².
pub fn cone_inertia(half_height: f32, radius: f32, mass: f32) -> Vec3 {
    let r2 = radius * radius;
    let i_axis = 0.3 * mass * r2;
    let i_perp = 0.15 * mass * r2 + 0.4 * mass * half_height * half_height;
    Vec3::new(i_perp, i_axis, i_perp)
}

/// Мировой обратный тензор инерции: R · diag(inv_local) · Rᵀ.
pub fn world_inverse_inertia(rotation: Quat, local_inverse: Vec3) -> Mat3 {
    let r = Mat3::from_quat(rotation);
    r * Mat3::from_diagonal(local_inverse) * r.transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aabb_basics() {
        let a = Aabb::new(Vec3::new(0.0, 0.0, 0.0), Vec3::new(2.0, 2.0, 2.0));
        let b = Aabb::new(Vec3::new(1.0, 1.0, 1.0), Vec3::new(3.0, 3.0, 3.0));
        assert!(a.overlaps(&b));
        let c = Aabb::new(Vec3::new(5.0, 0.0, 0.0), Vec3::new(6.0, 1.0, 1.0));
        assert!(!a.overlaps(&c));
        let u = Aabb::union(&a, &b);
        assert_eq!(u.min, Vec3::ZERO);
        assert_eq!(u.max, Vec3::splat(3.0));
        assert_eq!(a.surface_area(), 24.0);
        assert_eq!(a.volume(), 8.0);
    }

    #[test]
    fn aabb_transform_rotation() {
        // Куб 1×1×1 повёрнут на 90° вокруг Z вокруг начала: AABB стал 2×1×2
        // (полуразмеры 1,0.5,1 по X,Y,Z).
        let local = Aabb::new(Vec3::new(-1.0, -0.5, -1.0), Vec3::new(1.0, 0.5, 1.0));
        let world = local.transformed(
            Quat::from_rotation_z(std::f32::consts::FRAC_PI_2),
            Vec3::ZERO,
        );
        assert!((world.half_extents().x - 0.5).abs() < 1e-5);
        assert!((world.half_extents().y - 1.0).abs() < 1e-5);
        assert!((world.half_extents().z - 1.0).abs() < 1e-5);
    }

    #[test]
    fn aabb_rotated_bounds_enclose_all_eight_corners() {
        // Регрессия: третья ось должна использовать бит 4, а не бит 3.
        // Иначе наклонная коробка теряет углы из broad phase AABB.
        let local = Aabb::new(
            Vec3::new(-1.0, -2.0, -3.0),
            Vec3::new(1.0, 2.0, 3.0),
        );
        let offset = Vec3::new(4.0, -5.0, 2.0);
        let rotations = [
            Quat::from_rotation_x(0.7),
            Quat::from_rotation_y(0.8),
            Quat::from_rotation_z(1.1),
            Quat::from_euler(glam::EulerRot::XYZ, 0.3, -0.5, 0.8),
        ];
        for rotation in rotations {
            let world = local.transformed(rotation, offset);
            let mut reference = Aabb::invalid();
            for ix in [-1.0, 1.0] {
                for iy in [-2.0, 2.0] {
                    for iz in [-3.0, 3.0] {
                        let corner = rotation * Vec3::new(ix, iy, iz) + offset;
                        reference.include_point(corner);
                        let epsilon = 1e-5;
                        assert!(
                            (corner.cmpge(world.min - Vec3::splat(epsilon))
                                & corner.cmple(world.max + Vec3::splat(epsilon)))
                                .all(),
                            "rotated bounds missed corner {corner:?}: {world:?}",
                        );
                    }
                }
            }
            assert!((world.min - reference.min).length() < 1e-5);
            assert!((world.max - reference.max).length() < 1e-5);
        }
    }

    #[test]
    fn aabb_rotated_asymmetric_box_matches_abs_rotation_matrix() {
        let local = Aabb::new(
            Vec3::new(-1.0, -0.5, 0.3),
            Vec3::new(2.0, 1.0, 4.0),
        );
        let rotation = Quat::from_euler(glam::EulerRot::XYZ, 0.4, -0.7, 0.2);
        let offset = Vec3::new(2.0, 3.0, -1.0);
        let world = local.transformed(rotation, offset);
        let axes = Mat3::from_quat(rotation);
        let e = local.half_extents();
        let expected = axes.x_axis.abs() * e.x
            + axes.y_axis.abs() * e.y
            + axes.z_axis.abs() * e.z;
        let expected_center = rotation * local.center() + offset;
        assert!((world.center() - expected_center).length() < 1e-5);
        assert!((world.half_extents() - expected).length() < 1e-5);
    }

    #[test]
    fn skew_cross_product() {
        let w = Vec3::new(1.0, 2.0, 3.0);
        let r = Vec3::new(4.0, 5.0, 6.0);
        let m = skew(w);
        assert!((m * r - w.cross(r)).length() < 1e-6);
    }
}
