//! Свободные helpers: collide_pair_step, ray_cast_shape, импульсы, two_mut, eff_mass, tangent_axes, joint_channels (этап R11: механический вынос из world.rs без изменения логики).
use super::*;

pub(crate) fn collide_pair_step(a: &Body, b: &Body, dt: f32) -> Option<ContactManifold> {
    if a.sleeping && b.sleeping {
        return None;
    }
    // Сенсор-сенсор: события не нужны (как в Jolt) — пару не строим.
    if a.is_sensor && b.is_sensor {
        return None;
    }
    if let Some(m) = collide_bodies(a, b) {
        return Some(m);
    }
    // Сенсорные пары без спекулятивного CCD: сенсор ничего не останавливает
    // (иначе быстрый мувер «цеплялся» бы за триггер-объём).
    if a.is_sensor || b.is_sensor {
        return None;
    }
    // Спекулятивные контакты. Два пути: CCD-режим (быстрые муверы,
    // порог 0.25 м/шаг; сдвиг с учётом вращения — hull_speed) и
    // ротационный (В2-13): медленное тело с большой угловой скоростью —
    // точка оболочки (дуга торца капсулы, ребро бокса) проходит за шаг
    // больше slop и «перепрыгивает» поверхность, хотя |v| мал. Порог
    // только по вращательной части (линейные падающие тела идут по
    // прежнему пути — широкий порог ломал посадку и события Started).
    const SPECULATIVE_ROT_MIN_TRAVEL: f32 = 0.01;
    let rot_travel = |b: &Body| -> f32 {
        let w = b.angular_velocity.length();
        if w < 1e-6 {
            0.0
        } else {
            w * b.shape.local_bounds().half_extents().length() * dt
        }
    };
    let cast = if crate::ccd::needs_ccd(a, dt) {
        Some((crate::ccd::speculative_motion(a, b, dt), false))
    } else if crate::ccd::needs_ccd(b, dt) {
        Some((crate::ccd::speculative_motion(b, a, dt), true))
    } else if rot_travel(a) > SPECULATIVE_ROT_MIN_TRAVEL {
        Some((crate::ccd::speculative_motion(a, b, dt), false))
    } else if rot_travel(b) > SPECULATIVE_ROT_MIN_TRAVEL {
        Some((crate::ccd::speculative_motion(b, a, dt), true))
    } else {
        None
    };
    cast.and_then(|(motion, flip)| {
        crate::ccd::speculative_manifold(if flip { b } else { a }, if flip { a } else { b }, motion)
            .map(|mut m| {
                if flip {
                    // Мувер был B: разворачиваем пару к каноническому
                    // порядку индексов (normal из A в B сохраняется
                    // инверсией вместе с точками).
                    m.body_a = a.index;
                    m.body_b = b.index;
                    let p = &mut m.points[0];
                    p.normal = -p.normal;
                    std::mem::swap(&mut p.point1, &mut p.point2);
                }
                m
            })
    })
}

/// Единый фильтр для AABB/overlap/sweep запросов.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueryFilter {
    pub mask: u16,
    pub exclude: Option<BodyId>,
    pub include_sensors: bool,
    pub include_static: bool,
    pub include_dynamic: bool,
    pub include_kinematic: bool,
}

impl Default for QueryFilter {
    fn default() -> Self {
        Self {
            mask: 0xFFFF,
            exclude: None,
            include_sensors: false,
            include_static: true,
            include_dynamic: true,
            include_kinematic: true,
        }
    }
}

impl QueryFilter {
    pub fn new(mask: u16, exclude: Option<BodyId>, include_sensors: bool) -> Self {
        Self {
            mask,
            exclude,
            include_sensors,
            ..Self::default()
        }
    }

    pub fn dynamic_only(mut self) -> Self {
        self.include_static = false;
        self.include_kinematic = false;
        self.include_dynamic = true;
        self
    }

    pub(super) fn accepts(&self, id: BodyId, b: &Body) -> bool {
        b.alive
            && self.exclude != Some(id)
            && (self.mask & (1u16 << b.collision_layer)) != 0
            && (self.include_sensors || !b.is_sensor)
            && match b.motion_type {
                MotionType::Static => self.include_static,
                MotionType::Dynamic => self.include_dynamic,
                MotionType::Kinematic => self.include_kinematic,
            }
    }
}

/// Пересечение query-shape с телом мира. Нормаль направлена
/// от формы запроса к телу, depth > 0.
#[derive(Clone, Copy, Debug)]
pub struct OverlapHit {
    pub body: BodyId,
    pub normal: Vec3,
    pub depth: f32,
}

impl PhysicsSystem {
    /// Быстрый AABB-запрос: проверяет реальные bounds тела, а не только
    /// расширенный broad-phase proxy. Результат отсортирован по BodyId.
    pub fn overlap_aabb(
        &self,
        bounds: crate::math::Aabb,
        exclude: Option<BodyId>,
        mask: u16,
        include_sensors: bool,
    ) -> Vec<BodyId> {
        self.overlap_aabb_filtered(bounds, QueryFilter::new(mask, exclude, include_sensors))
    }

    pub fn overlap_aabb_filtered(
        &self,
        bounds: crate::math::Aabb,
        filter: QueryFilter,
    ) -> Vec<BodyId> {
        let mut hits = Vec::new();
        self.tree.aabb_traverse(&bounds, |index| {
            let id = BodyId(index);
            let b = &self.bodies[index as usize];
            if filter.accepts(id, b)
                && b.shape
                    .local_bounds()
                    .transformed(b.rotation, b.position)
                    .overlaps(&bounds)
            {
                hits.push(id);
            }
            true
        });
        hits.sort_unstable();
        hits
    }

    /// Точное положительное пересечение формы с коллайдерами мира.
    /// Использует BroadTree для кандидатов и narrow phase для проверки.
    /// Для сенсоров физическое разрешение не выполняется, но их можно
    /// включить в query через include_sensors.
    pub fn overlap_shape(
        &self,
        shape: &Shape,
        position: Vec3,
        rotation: Quat,
        exclude: Option<BodyId>,
        mask: u16,
        include_sensors: bool,
    ) -> Vec<OverlapHit> {
        self.overlap_shape_filtered(
            shape,
            position,
            rotation,
            QueryFilter::new(mask, exclude, include_sensors),
        )
    }

    pub fn overlap_shape_filtered(
        &self,
        shape: &Shape,
        position: Vec3,
        rotation: Quat,
        filter: QueryFilter,
    ) -> Vec<OverlapHit> {
        let bounds = shape.local_bounds().transformed(rotation, position);
        let mut hits = Vec::new();
        self.tree.aabb_traverse(&bounds, |index| {
            let id = BodyId(index);
            let b = &self.bodies[index as usize];
            if !filter.accepts(id, b) {
                return true;
            }
            if !b
                .shape
                .local_bounds()
                .transformed(b.rotation, b.position)
                .overlaps(&bounds)
            {
                return true;
            }
            if let Some(contact) = crate::narrow::collide_pose_with_pose(
                shape,
                position,
                rotation,
                u32::MAX,
                0.5,
                &b.shape,
                b.position,
                b.rotation,
                index,
                b.friction,
            ) {
                if let Some(p) = contact
                    .points
                    .iter()
                    .max_by(|a, b| a.penetration.total_cmp(&b.penetration))
                {
                    hits.push(OverlapHit {
                        body: id,
                        normal: p.normal,
                        depth: p.penetration,
                    });
                }
            }
            true
        });
        hits.sort_by_key(|h| h.body);
        hits
    }

    pub fn overlap_sphere(
        &self,
        center: Vec3,
        radius: f32,
        exclude: Option<BodyId>,
        mask: u16,
        include_sensors: bool,
    ) -> Vec<OverlapHit> {
        if radius <= 0.0 {
            return Vec::new();
        }
        self.overlap_shape(
            &Shape::Sphere { radius },
            center,
            Quat::IDENTITY,
            exclude,
            mask,
            include_sensors,
        )
    }

    pub fn overlap_box(
        &self,
        center: Vec3,
        half: Vec3,
        rotation: Quat,
        exclude: Option<BodyId>,
        mask: u16,
        include_sensors: bool,
    ) -> Vec<OverlapHit> {
        if half.min_element() <= 0.0 {
            return Vec::new();
        }
        self.overlap_shape(
            &Shape::Box { half },
            center,
            rotation,
            exclude,
            mask,
            include_sensors,
        )
    }

    pub fn overlap_capsule(
        &self,
        center: Vec3,
        radius: f32,
        half_height: f32,
        rotation: Quat,
        exclude: Option<BodyId>,
        mask: u16,
        include_sensors: bool,
    ) -> Vec<OverlapHit> {
        if radius <= 0.0 || half_height < 0.0 {
            return Vec::new();
        }
        self.overlap_shape(
            &Shape::Capsule {
                half_height,
                radius,
            },
            center,
            rotation,
            exclude,
            mask,
            include_sensors,
        )
    }
}

/// Результат непрерывного sweep: toi — доля смещения в интервале [0,1].
/// normal направлена от движущейся формы к препятствию.
#[derive(Clone, Copy, Debug)]
pub struct ShapeCastHit {
    pub body: BodyId,
    pub toi: f32,
    pub normal: Vec3,
    pub point: Vec3,
}

/// Conservative advancement по GJK distance двух выпуклых форм.
/// Приближается к первой точке касания с защитным зазором 0.1 мм.
/// Функция target_support возвращает МИРОВУЮ опору статичной цели.
/// В отличие от дискретных временных выборок не пропускает тонкие
/// треугольники при длинном перемещении.
fn cast_convex_against_support(
    moving: &Shape,
    from: Vec3,
    rotation: Quat,
    displacement: Vec3,
    target_support: &dyn Fn(Vec3) -> Vec3,
) -> Option<(f32, Vec3, Vec3)> {
    const SLOP: f32 = 1e-4;
    const ITERATIONS: usize = 64;
    let inverse = rotation.inverse();
    let mut t = 0.0_f32;
    let mut last_n = displacement.normalize_or_zero();
    for _ in 0..ITERATIONS {
        let moving_support =
            |d: Vec3| -> Vec3 { rotation * moving.support(inverse * d) + from + displacement * t };
        match crate::gjk::gjk_closest(&moving_support, target_support) {
            crate::gjk::GjkResult::Intersecting => {
                let p = moving_support(last_n);
                return Some((t, last_n, p));
            }
            crate::gjk::GjkResult::Separated {
                point_a,
                point_b,
                distance,
            } => {
                if !distance.is_finite() {
                    return None;
                }
                if distance <= SLOP {
                    return Some((t, last_n, point_a));
                }
                let normal = (point_b - point_a) / distance;
                last_n = normal;
                let closing = displacement.dot(normal);
                if closing <= 1e-8 {
                    return None;
                }
                // Шагаем не дальше гарантированного дистанцией участка.
                // Малый запас сглаживает ошибки свидетелей GJK.
                let advance = ((distance - SLOP) / closing).max(1e-6);
                t += advance;
                if t > 1.0 {
                    return None;
                }
            }
        }
    }
    None
}

/// Ближайшая пара точек между отрезком капсулы и локальным OBB.
/// Квадрат расстояния от точки отрезка до AABB выпуклый по параметру,
/// поэтому бинарный поиск по знаку производной находит минимум без GJK.
fn closest_segment_box(p0: Vec3, p1: Vec3, half: Vec3) -> (Vec3, Vec3) {
    let edge = p1 - p0;
    let mut lo = 0.0_f32;
    let mut hi = 1.0_f32;
    for _ in 0..28 {
        let t = (lo + hi) * 0.5;
        let p = p0 + edge * t;
        let q = p.clamp(-half, half);
        if (p - q).dot(edge) > 0.0 {
            hi = t;
        } else {
            lo = t;
        }
    }
    let p = p0 + edge * ((lo + hi) * 0.5);
    (p, p.clamp(-half, half))
}

/// Continuous capsule-vs-box: точная геометрия бокса/сегмента,
/// в отличие от GJK distance, который может вырождаться при
/// движении вдоль параллельных плоских граней. Sweep движет капсулу
/// только поступательно, а ориентация может быть любой.
#[allow(clippy::too_many_arguments)]
fn cast_capsule_against_box(
    from: Vec3,
    rotation: Quat,
    half_height: f32,
    radius: f32,
    displacement: Vec3,
    box_pos: Vec3,
    box_rot: Quat,
    half: Vec3,
) -> Option<(f32, Vec3, Vec3)> {
    if radius <= 0.0 || half_height < 0.0 {
        return None;
    }
    const SLOP: f32 = 1e-4;
    let box_inv = box_rot.inverse();
    let axis = box_inv * (rotation * Vec3::Y) * half_height;
    let local_center = box_inv * (from - box_pos);
    let motion = box_inv * displacement;
    let mut toi = 0.0_f32;

    for _ in 0..64 {
        let center = local_center + motion * toi;
        let (p, q) = closest_segment_box(center - axis, center + axis, half);
        let separation = q - p;
        let distance = separation.length();
        let local_normal = if distance > 1e-8 {
            separation / distance
        } else {
            motion.normalize_or_zero()
        };
        if distance <= radius + SLOP {
            let normal = box_rot * local_normal;
            let point = box_rot * (p + local_normal * radius) + box_pos;
            return Some((toi, normal, point));
        }
        let closing = motion.dot(local_normal);
        if closing <= 1e-8 {
            return None;
        }
        let advance = ((distance - radius - SLOP) / closing).max(1e-6);
        toi += advance;
        if toi > 1.0 {
            return None;
        }
    }
    None
}

/// Сфера против треугольника: точное расстояние до плоскости,
/// рёбер и вершин. Стабильнее GJK для треугольника нулевой толщины.
fn cast_sphere_triangle(
    origin: Vec3,
    radius: f32,
    displacement: Vec3,
    triangle: [Vec3; 3],
) -> Option<(f32, Vec3, Vec3)> {
    if radius <= 0.0 {
        return None;
    }
    const SLOP: f32 = 1e-4;
    let mut t = 0.0_f32;
    for _ in 0..64 {
        let center = origin + displacement * t;
        let closest =
            crate::mesh::closest_point_triangle(center, triangle[0], triangle[1], triangle[2]);
        let offset = closest - center;
        let dist = offset.length();
        let normal = if dist > 1e-8 {
            offset / dist
        } else {
            displacement.normalize_or_zero()
        };
        if dist <= radius + SLOP {
            return Some((t, normal, center + normal * radius));
        }
        let closing = displacement.dot(normal);
        if closing <= 1e-8 {
            return None;
        }
        t += ((dist - radius - SLOP) / closing).max(1e-6);
        if t > 1.0 {
            return None;
        }
    }
    None
}

impl PhysicsSystem {
    /// Непрерывное перемещение одной выпуклой формы через физический
    /// мир. Возвращает первый контакт, в том числе с triangle mesh и
    /// любыми вложенными Compound. Не меняет состояние мира.
    #[allow(clippy::too_many_arguments)]
    pub fn shape_cast(
        &self,
        moving: &Shape,
        from: Vec3,
        rotation: Quat,
        displacement: Vec3,
        exclude: Option<BodyId>,
        mask: u16,
        include_sensors: bool,
    ) -> Option<ShapeCastHit> {
        self.shape_cast_filtered(
            moving,
            from,
            rotation,
            displacement,
            QueryFilter::new(mask, exclude, include_sensors),
        )
    }

    /// Отдельный sweep для взаимодействия персонажа с динамикой:
    /// статический пол и kinematic-платформы не скрывают первое
    /// столкновение с физическим телом, которое можно толкать.
    #[allow(clippy::too_many_arguments)]
    pub fn shape_cast_dynamic(
        &self,
        moving: &Shape,
        from: Vec3,
        rotation: Quat,
        displacement: Vec3,
        exclude: Option<BodyId>,
        mask: u16,
    ) -> Option<ShapeCastHit> {
        self.shape_cast_filtered(
            moving,
            from,
            rotation,
            displacement,
            QueryFilter::new(mask, exclude, false).dynamic_only(),
        )
    }

    /// Первое столкновение при sweep с единым фильтром слоёв,
    /// сенсоров, исключённого тела и типов движения.
    pub fn shape_cast_filtered(
        &self,
        moving: &Shape,
        from: Vec3,
        rotation: Quat,
        displacement: Vec3,
        filter: QueryFilter,
    ) -> Option<ShapeCastHit> {
        if !moving.is_convex() || !from.is_finite() || !displacement.is_finite() {
            return None;
        }
        let start = moving.local_bounds().transformed(rotation, from);
        let end = moving
            .local_bounds()
            .transformed(rotation, from + displacement);
        let swept = crate::math::Aabb::union(&start, &end);
        let mut closest: Option<ShapeCastHit> = None;
        self.tree.aabb_traverse(&swept, |index| {
            let body = &self.bodies[index as usize];
            if !filter.accepts(BodyId(index), body) {
                return true;
            }
            let mut candidates = vec![(&body.shape, body.position, body.rotation)];
            while let Some((shape, pos, rot)) = candidates.pop() {
                // Отсекаем невидимые для sweep дочерние формы до
                // дорогостоящего GJK/BVH. Важно брать трансформированный
                // локальный AABB: он консервативен при любом вращении.
                if !shape.local_bounds().transformed(rot, pos).overlaps(&swept) {
                    continue;
                }
                if let Shape::Compound { children } = shape {
                    for child in children.iter().rev() {
                        candidates.push((
                            &child.shape,
                            pos + rot * child.translation,
                            rot * child.rotation,
                        ));
                    }
                    continue;
                }
                let mut consider = |hit: Option<(f32, Vec3, Vec3)>| {
                    let Some((toi, normal, point)) = hit else {
                        return;
                    };
                    if closest.as_ref().is_none_or(|old| toi < old.toi) {
                        closest = Some(ShapeCastHit {
                            body: BodyId(index),
                            toi,
                            normal,
                            point,
                        });
                    }
                };
                match shape {
                    Shape::Mesh { mesh } => {
                        // Тримеш не выпуклый: перебираем только
                        // треугольники BVH, пересекающие swept AABB.
                        let inv = rot.inverse();
                        let mut local = crate::math::Aabb::invalid();
                        for i in 0..8 {
                            let p = Vec3::new(
                                if i & 1 == 0 { swept.min.x } else { swept.max.x },
                                if i & 2 == 0 { swept.min.y } else { swept.max.y },
                                if i & 4 == 0 { swept.min.z } else { swept.max.z },
                            );
                            local.include_point(inv * (p - pos));
                        }
                        mesh.for_each_triangle_overlapping(&local, |_, tri| {
                            let world_tri =
                                [rot * tri[0] + pos, rot * tri[1] + pos, rot * tri[2] + pos];
                            let support = |d: Vec3| -> Vec3 {
                                let mut best = world_tri[0];
                                for &p in &world_tri[1..] {
                                    if p.dot(d) > best.dot(d) {
                                        best = p;
                                    }
                                }
                                best
                            };
                            consider(if let Shape::Sphere { radius } = moving {
                                cast_sphere_triangle(from, *radius, displacement, world_tri)
                            } else {
                                cast_convex_against_support(
                                    moving,
                                    from,
                                    rotation,
                                    displacement,
                                    &support,
                                )
                            });
                            true
                        });
                    }
                    Shape::Box { half } => {
                        if let Shape::Capsule {
                            half_height,
                            radius,
                        } = moving
                        {
                            consider(cast_capsule_against_box(
                                from,
                                rotation,
                                *half_height,
                                *radius,
                                displacement,
                                pos,
                                rot,
                                *half,
                            ));
                        } else {
                            let inv = rot.inverse();
                            let support = |d: Vec3| rot * shape.support(inv * d) + pos;
                            consider(cast_convex_against_support(
                                moving,
                                from,
                                rotation,
                                displacement,
                                &support,
                            ));
                        }
                    }
                    _ if shape.is_convex() => {
                        let inv = rot.inverse();
                        let support = |d: Vec3| rot * shape.support(inv * d) + pos;
                        consider(cast_convex_against_support(
                            moving,
                            from,
                            rotation,
                            displacement,
                            &support,
                        ));
                    }
                    _ => {}
                }
            }
            true
        });
        closest
    }
}

/// Рейкаст по форме (локально): (t, локальная нормаль поверхности).
pub(crate) fn ray_cast_shape(
    shape: &Shape,
    origin: Vec3,
    dir: Vec3,
    max_t: f32,
) -> Option<(f32, Vec3)> {
    match shape {
        Shape::Sphere { radius } => {
            let t = shape.ray_cast_local(origin, dir, max_t)?;
            let hit = origin + dir * t;
            Some((t, (hit / *radius).normalize_or_zero()))
        }
        Shape::Box { half } => {
            let t = shape.ray_cast_local(origin, dir, max_t)?;
            let hit = origin + dir * t;
            let d = hit.abs() / half.max(Vec3::splat(1e-6));
            let axis = if d.x >= d.y && d.x >= d.z {
                0
            } else if d.y >= d.z {
                1
            } else {
                2
            };
            let mut n = Vec3::ZERO;
            n[axis] = if hit[axis] >= 0.0 { 1.0 } else { -1.0 };
            Some((t, n))
        }
        Shape::Capsule {
            half_height,
            radius: _,
        } => {
            let t = shape.ray_cast_local(origin, dir, max_t)?;
            let hit = origin + dir * t;
            let axis_p = hit.clamp(
                Vec3::new(0.0, -*half_height, 0.0),
                Vec3::new(0.0, *half_height, 0.0),
            );
            let radial = hit - axis_p;
            // На колпачке радиальная составляющая ~0 — берём ось y.
            let n = if radial.length_squared() < 1e-8 {
                Vec3::Y * if hit.y >= 0.0 { 1.0 } else { -1.0 }
            } else {
                radial.normalize_or_zero()
            };
            Some((t, n))
        }
        Shape::Cylinder {
            half_height,
            radius,
        } => {
            let t = shape.ray_cast_local(origin, dir, max_t)?;
            let hit = origin + dir * t;
            let radial = Vec3::new(hit.x, 0.0, hit.z);
            // Крышка (|y| = hh внутри диска) — нормаль ±Y, иначе бок.
            let n = if hit.y.abs() >= *half_height - 1e-4
                && radial.length_squared() <= radius * radius + 1e-4
            {
                Vec3::Y * if hit.y >= 0.0 { 1.0 } else { -1.0 }
            } else {
                radial.normalize_or_zero()
            };
            Some((t, n))
        }
        Shape::Cone {
            half_height,
            radius,
        } => {
            let t = shape.ray_cast_local(origin, dir, max_t)?;
            let hit = origin + dir * t;
            if hit.y <= -*half_height + 1e-4 {
                // База — нормаль вниз.
                return Some((t, -Vec3::Y));
            }
            // Бок: нормаль — градиент f = |xz|² − ρ(y)² (ρ линейна по y).
            let k = radius * radius / (4.0 * half_height * half_height);
            let mut n = Vec3::new(2.0 * hit.x, 2.0 * k * (*half_height - hit.y), 2.0 * hit.z)
                .normalize_or_zero();
            if n.dot(dir) > 0.0 {
                n = -n;
            }
            Some((t, n))
        }
        Shape::Hull { .. } => {
            // В2-5: точный каст с нормалью поверхности (GJK-каст);
            // фолбэк — v1-аппроксимация по локальному AABB.
            if let Some((t, n)) = shape.ray_cast_local_exact(origin, dir, max_t) {
                return Some((t, n));
            }
            let t = shape.ray_cast_local(origin, dir, max_t)?;
            // v1: нормаль по AABB-аппроксимации (см. shapes.rs).
            let b = shape.local_bounds();
            let hit = origin + dir * t - b.center();
            let he = b.half_extents();
            let d = hit.abs() / he.max(Vec3::splat(1e-6));
            let axis = if d.x >= d.y && d.x >= d.z {
                0
            } else if d.y >= d.z {
                1
            } else {
                2
            };
            let mut n = Vec3::ZERO;
            n[axis] = if hit[axis] >= 0.0 { 1.0 } else { -1.0 };
            Some((t, n))
        }
        Shape::Compound { children } => {
            let mut best: Option<(f32, Vec3)> = None;
            for c in children {
                let inv = c.rotation.inverse();
                let lo = inv * (origin - c.translation);
                let ld = inv * dir;
                if let Some((t, n)) = ray_cast_shape(&c.shape, lo, ld, max_t) {
                    if best.is_none_or(|(bt, _)| t < bt) {
                        best = Some((t, c.rotation * n));
                    }
                }
            }
            best
        }
        Shape::Mesh { mesh } => mesh.ray_cast(origin, dir, max_t),
    }
}

/// Пара тел из слайса (a ≠ b; слоты живые на момент вызова).
pub(crate) fn two_mut(bodies: &mut [Body], a: u32, b: u32) -> (&mut Body, &mut Body) {
    debug_assert_ne!(a, b);
    let (a, b) = (a as usize, b as usize);
    assert!(
        a < bodies.len() && b < bodies.len(),
        "two_mut вне среза: a={a} b={b} len={}",
        bodies.len()
    );
    if a < b {
        let (l, r) = bodies.split_at_mut(b);
        (&mut l[a], &mut r[0])
    } else {
        let (l, r) = bodies.split_at_mut(a);
        (&mut r[0], &mut l[b])
    }
}

pub(crate) fn apply_impulse(body: &mut Body, j: Vec3, r: Vec3) {
    if body.motion_type != MotionType::Dynamic {
        return;
    }
    body.linear_velocity += j * body.inverse_mass;
    body.angular_velocity += body.inverse_inertia_world * r.cross(j);
}

pub(crate) fn apply_angular(body: &mut Body, j: Vec3) {
    if body.motion_type != MotionType::Dynamic {
        return;
    }
    body.angular_velocity += body.inverse_inertia_world * j;
}

/// Угловой импульс j с компенсацией в точке p: ω += I⁻¹·j и такой
/// линейный импульс, что точка p не меняет скорости (тело вращается
/// вокруг оси через p, а не центра масс). Для twist-каналов джойнтов
/// (В2-6): некомпенсированная пара сдвигает якорную точку, и линейные
/// каналы джойнта (ответив импульсом с плечом) гонят twist (наблюдено:
/// ω уходит в ~2× цели). Warm start мотора обязан повторять тот же
/// закон приложения, иначе эффект двоится.
pub(crate) fn apply_angular_about(body: &mut Body, j: Vec3, p: Vec3) {
    if body.motion_type != MotionType::Dynamic {
        return;
    }
    let d_omega = body.inverse_inertia_world * j;
    body.angular_velocity += d_omega;
    let dv = d_omega.cross(body.position - p);
    body.linear_velocity += dv;
}

pub(crate) fn rel_vel(a: &Body, b: &Body, r_a: Vec3, r_b: Vec3) -> Vec3 {
    (a.linear_velocity + a.angular_velocity.cross(r_a))
        - (b.linear_velocity + b.angular_velocity.cross(r_b))
}

pub(crate) fn eff_mass(
    n: Vec3,
    r_a: Vec3,
    r_b: Vec3,
    inv_ma: f32,
    inv_mb: f32,
    inv_i_a: &Mat3,
    inv_i_b: &Mat3,
) -> f32 {
    let ra_x_n = r_a.cross(n);
    let rb_x_n = r_b.cross(n);
    inv_ma + inv_mb + ra_x_n.dot(*inv_i_a * ra_x_n) + rb_x_n.dot(*inv_i_b * rb_x_n)
}

pub(crate) fn tangent_axes(axis_world: Vec3) -> (Vec3, Vec3) {
    let x = if axis_world.abs().y < 0.9 {
        axis_world.cross(Vec3::Y).normalize_or_zero()
    } else {
        axis_world.cross(Vec3::X).normalize_or_zero()
    };
    let z = axis_world.cross(x).normalize_or_zero();
    (x, z)
}

pub(crate) fn joint_channels(kind: JointKind, axis_world: Vec3) -> Vec<(Vec3, bool, usize)> {
    let (x, z) = tangent_axes(axis_world);
    let mut ch = Vec::with_capacity(6);
    match kind {
        JointKind::Slider => {
            // Вдоль оси свободно (лимиты хода — отдельный блок solve).
            ch.push((x, true, 0));
            ch.push((z, true, 1));
            ch.push((x, false, 3));
            ch.push((axis_world, false, 4));
            ch.push((z, false, 5));
        }
        JointKind::Distance => {
            // Одно уравнение: расстояние между якорями. Направление
            // передаётся вызывающим через axis_world = нормаль «из A
            // в B» (solve_joint_channels считает из позиций тел).
            ch.push((axis_world, true, 0));
        }
        JointKind::Fixed | JointKind::Spherical | JointKind::Revolute | JointKind::SwingTwist => {
            for k in 0..3 {
                ch.push((
                    Vec3::new(
                        if k == 0 { 1.0 } else { 0.0 },
                        if k == 1 { 1.0 } else { 0.0 },
                        if k == 2 { 1.0 } else { 0.0 },
                    ),
                    true,
                    k,
                ));
            }
            match kind {
                JointKind::Fixed => {
                    ch.push((x, false, 3));
                    ch.push((z, false, 4));
                    ch.push((axis_world, false, 5));
                }
                JointKind::Revolute => {
                    ch.push((x, false, 3));
                    ch.push((z, false, 4));
                }
                _ => {}
            }
        }
    }
    ch
}
