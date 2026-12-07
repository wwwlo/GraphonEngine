//! Narrow phase: контактные manifold'ы для пар тел.
//!
//! Конвенция контакта: normal — из тела A в тело B; point1 на
//! поверхности A, point2 на поверхности B; penetration > 0 =
//! проникновение (глубина), penetration < 0 — спекулятивный зазор (CCD,
//! ccd.rs): солвер разрешает сближение на (−penetration − slop) за шаг.
//! Гравитация вдавливает тело на глубину порядка g·dt² за кадр — обычные
//! контакты это подбирают, спекулятивные не нужны.
//!
//! Источники: сфера-сфера/капсула-капсула/сфера-капсула — прямые
//! формулы; бокс-бокс — SAT по 15 осям + клиппинг граней (по мотивам
//! Jolt BoxBox); капсула-бокс и всё с hull — GJK/EPA (gjk.rs);
//! меш — треугольники своего BVH против примитива.

use glam::{Mat3, Quat, Vec3};

use crate::body::Body;
use crate::gjk::{convex_contact, gjk_closest, GjkResult};
use crate::math::Aabb;
use crate::mesh::{
    closest_point_segment_segment, closest_point_segment_triangle, closest_point_triangle,
};
use crate::shapes::Shape;

/// Максимум точек в manifold'е (бокс-бокс даёт 4, меш — до 8 лучших).
const MAX_MANIFOLD_POINTS: usize = 8;

/// Одна точка контакта (мировые координаты).
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct ContactPoint {
    /// Точка на поверхности тела A.
    pub point1: Vec3,
    /// Точка на поверхности тела B.
    pub point2: Vec3,
    /// Нормаль из A в B.
    pub normal: Vec3,
    /// Глубина проникновения (> 0; 0 = касание).
    pub penetration: f32,
    /// Признак для warm starting (стабилен для бокс-бокс; у GJK-контактов
    /// матчинг на стороне солвера — по близости точек).
    pub feature: u16,
}

/// Manifold контактов пары тел.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct ContactManifold {
    pub body_a: u32,
    pub body_b: u32,
    pub points: Vec<ContactPoint>,
    /// Сенсорная пара: контакты существуют для событий, но не идут в
    /// солвер (prepare_contacts строит пустое ограничение).
    pub is_sensor: bool,
    /// Retained-манифолд (В2-13): восстановлен из кэша warm starting
    /// после потери касания в narrow phase (миграция контакта по стыку,
    /// микроотрыв качки). Нулевая глубина, гасит только сближение;
    /// warm start НЕ применяется (иначе «зомби» накапливает импульсы)
    /// и в кэш не пишется (иначе точка бессрочна).
    pub retained: bool,
    /// Среднее трение пары (как дефолт rapier/Jolt average).
    pub friction: f32,
    /// Упругость пары (максимум — авторский restitution не съедается
    /// об нулевой пол, как в rapier-версии с CombineRule::Max).
    pub restitution: f32,
}

/// Тело-участник пары: форма + мировой трансформ.
#[derive(Clone, Copy)]
struct Instance<'a> {
    shape: &'a Shape,
    pos: Vec3,
    rot: Quat,
}

impl<'a> Instance<'a> {
    fn to_world(&self, p: Vec3) -> Vec3 {
        self.rot * p + self.pos
    }
    fn to_world_dir(&self, d: Vec3) -> Vec3 {
        self.rot * d
    }
    /// Консервативный мировой AABB (false negatives недопустимы).
    fn world_bounds(&self) -> Aabb {
        self.shape.local_bounds().transformed(self.rot, self.pos)
    }
}

/// Пара тел → manifold (или None). Трение/упругость комбинируются здесь.
pub fn collide_bodies(a: &Body, b: &Body) -> Option<ContactManifold> {
    // Пары без динамики солверу не нужны (статика-статика,
    // статика-kinematic) — страхуемся на случай прямого вызова.
    if !a.motion_type.is_dynamic() && !b.motion_type.is_dynamic() {
        return None;
    }
    let mut m = collide_pair(
        &a.shape,
        a.position,
        a.rotation,
        a.index,
        a.friction,
        a.restitution,
        &b.shape,
        b.position,
        b.rotation,
        b.index,
        b.friction,
        b.restitution,
    )?;
    m.is_sensor = a.is_sensor || b.is_sensor;
    Some(m)
}

/// Гипотетическая поза формы против позы формы (CCD-откат против
/// мешей, ccd.rs; снимки поз передаются явно — откат идёт во время
/// мутабельного прохода по телам). Индексы подменные (index_hint) —
/// солверу не отдаётся, важны факт/глубина проникновения.
#[allow(clippy::too_many_arguments)]
pub fn collide_pose_with_pose(
    shape_a: &Shape,
    pos_a: Vec3,
    rot_a: Quat,
    index_a: u32,
    friction_a: f32,
    shape_b: &Shape,
    pos_b: Vec3,
    rot_b: Quat,
    index_b: u32,
    friction_b: f32,
) -> Option<ContactManifold> {
    collide_pair(
        shape_a, pos_a, rot_a, index_a, friction_a, 0.0, shape_b, pos_b, rot_b, index_b,
        friction_b, 0.0,
    )
}

#[allow(clippy::too_many_arguments)]
fn collide_pair(
    shape_a: &Shape,
    pos_a: Vec3,
    rot_a: Quat,
    index_a: u32,
    friction_a: f32,
    restitution_a: f32,
    shape_b: &Shape,
    pos_b: Vec3,
    rot_b: Quat,
    index_b: u32,
    friction_b: f32,
    restitution_b: f32,
) -> Option<ContactManifold> {
    let ia = Instance {
        shape: shape_a,
        pos: pos_a,
        rot: rot_a,
    };
    let ib = Instance {
        shape: shape_b,
        pos: pos_b,
        rot: rot_b,
    };
    let mut points = Vec::new();
    collide_shapes(&ia, &ib, 0, &mut points);
    // Нулевые касания (touching, overlap = 0) не считаем контактом:
    // иначе соприкосновённые якоря/стопка порождают фантомное трение
    // (rapier контакт при нулевом зазоре не генерирует).
    points.retain(|p| p.penetration > 1e-4);
    if points.is_empty() {
        return None;
    }
    // Меш может насыпать больше точек — оставляем самые глубокие.
    points.sort_by(|p, q| {
        q.penetration
            .partial_cmp(&p.penetration)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    points.truncate(MAX_MANIFOLD_POINTS);
    Some(ContactManifold {
        body_a: index_a,
        body_b: index_b,
        points,
        is_sensor: false,
        retained: false,
        friction: 0.5 * (friction_a + friction_b),
        restitution: restitution_a.max(restitution_b),
    })
}

/// Итеративный диспетчер Compound. Границы каждого узла вычисляются
/// один раз при попадании в стек; ветви с непересекающимися AABB
/// отсекаются до дорогостоящего GJK/EPA и mesh-convex narrow phase.
/// Вложенные Compound сохраняют порядок обхода и трансформы детей.
fn collide_shapes(a: &Instance, b: &Instance, _depth: u32, out: &mut Vec<ContactPoint>) {
    if !matches!(a.shape, Shape::Compound { .. }) && !matches!(b.shape, Shape::Compound { .. }) {
        collide_leaf_shapes(a, b, out);
        return;
    }
    // AABB консервативен: даже при наклонной геометрии реальный контакт
    // не может существовать, если мировые границы не пересекаются.
    // Кэшируем границы неизменной стороны при раскрытии другой.
    let mut pending = vec![(*a, a.world_bounds(), *b, b.world_bounds())];
    while let Some((a, bounds_a, b, bounds_b)) = pending.pop() {
        if !bounds_a.overlaps(&bounds_b) {
            continue;
        }
        if let Shape::Compound { children } = a.shape {
            for c in children.iter().rev() {
                let child = Instance {
                    shape: &c.shape,
                    pos: a.to_world(c.translation),
                    rot: a.rot * c.rotation,
                };
                let bounds_child = child.world_bounds();
                if bounds_child.overlaps(&bounds_b) {
                    pending.push((child, bounds_child, b, bounds_b));
                }
            }
        } else if let Shape::Compound { children } = b.shape {
            for c in children.iter().rev() {
                let child = Instance {
                    shape: &c.shape,
                    pos: b.to_world(c.translation),
                    rot: b.rot * c.rotation,
                };
                let bounds_child = child.world_bounds();
                if bounds_a.overlaps(&bounds_child) {
                    pending.push((a, bounds_a, child, bounds_child));
                }
            }
        } else {
            collide_leaf_shapes(&a, &b, out);
        }
    }
}

/// Узкая фаза для уже раскрытых листьев compound.
fn collide_leaf_shapes(a: &Instance, b: &Instance, out: &mut Vec<ContactPoint>) {
    // Сфера против настоящего цилиндра/конуса: аналитическая точка
    // на поверхности (торец, образующая, кромка). 12-sided proxy здесь
    // неточен, особенно у вершин и плоских крышек.
    if let Shape::Sphere { radius } = a.shape {
        if matches!(b.shape, Shape::Cylinder { .. } | Shape::Cone { .. }) {
            if let Some(hit) = sphere_round(a.pos, *radius, b) {
                out.push(hit);
            }
            return;
        }
    }
    if let Shape::Sphere { radius } = b.shape {
        if matches!(a.shape, Shape::Cylinder { .. } | Shape::Cone { .. }) {
            if let Some(mut hit) = sphere_round(b.pos, *radius, a) {
                hit.normal = -hit.normal;
                std::mem::swap(&mut hit.point1, &mut hit.point2);
                out.push(hit);
            }
            return;
        }
    }
    if let Shape::Mesh { mesh } = a.shape {
        collide_mesh_convex(mesh, a, b, true, out);
        return;
    }
    if let Shape::Mesh { mesh } = b.shape {
        collide_mesh_convex(mesh, b, a, false, out);
        return;
    }
    // Коллайдеры с плоскими торцевыми гранями (цилиндр/конус/hull) против
    // большого бокса: голый GJK честно «разделяет» пару на мелком
    // проникновении крышки/грани — тело проваливается. Проксируем БОКС
    // тримешем: конвекс остаётся маленьким (опорный тест по плоскости
    // треугольника не даёт мусорных боковых контактов, дальние грани
    // отсекаются GJK-расстоянием). Остальные пары цилиндра/конуса — прокси
    // круглой формы (сфера/капсула имеют точные ветки по расстоянию,
    // hull без бокса — близкий масштаб).
    // Proxy mesh и его BVH переиспользуются в thread-local кэше.
    if matches!(a.shape, Shape::Cylinder { .. } | Shape::Cone { .. })
        || matches!(b.shape, Shape::Cylinder { .. } | Shape::Cone { .. })
        || matches!(
            (a.shape, b.shape),
            (Shape::Box { .. }, Shape::Hull { .. }) | (Shape::Hull { .. }, Shape::Box { .. })
        )
    {
        collide_round_pair(a, b, out);
        return;
    }

    match (a.shape, b.shape) {
        (Shape::Sphere { radius: ra }, Shape::Sphere { radius: rb }) => {
            if let Some(p) = sphere_sphere(a.pos, *ra, b.pos, *rb) {
                out.push(p);
            }
        }
        (Shape::Sphere { radius }, Shape::Box { half }) => {
            if let Some(p) = sphere_box(a.pos, *radius, b, *half) {
                out.push(p);
            }
        }
        (Shape::Box { half }, Shape::Sphere { radius }) => {
            if let Some(mut p) = sphere_box(b.pos, *radius, a, *half) {
                p.normal = -p.normal;
                std::mem::swap(&mut p.point1, &mut p.point2);
                out.push(p);
            }
        }
        (
            Shape::Capsule {
                half_height: ha,
                radius: ra,
            },
            Shape::Capsule {
                half_height: hb,
                radius: rb,
            },
        ) => {
            let (pa, pb) = capsule_segment(a, *ha);
            let (qa, qb) = capsule_segment(b, *hb);
            let axis_a = (pb - pa).normalize_or_zero();
            let axis_b = (qb - qa).normalize_or_zero();
            if axis_a.dot(axis_b).abs() > 0.99 {
                // Параллельные оси (В2-13): одна точка «сегмент-к-
                // сегменту» не держит крен — кладём концы БОЛЕЕ
                // КОРОТКОГО сегмента против другого (2 точки с
                // собственными глубинами, как Jolt для parallel
                // capsules).
                if *ha <= *hb {
                    for (k, &end) in [pa, pb].iter().enumerate() {
                        let other = closest_point_segment_point(qa, qb, end);
                        push_rounded_contact(out, end, *ra, other, *rb, 1 + k as u16);
                    }
                } else {
                    for (k, &end) in [qa, qb].iter().enumerate() {
                        let other = closest_point_segment_point(pa, pb, end);
                        push_rounded_contact(out, other, *ra, end, *rb, 1 + k as u16);
                    }
                }
            } else {
                let (ca, cb) = closest_point_segment_segment(pa, pb, qa, qb);
                // Признак — ближайший конец сегмента A (стабилен между
                // шагами при перекате).
                let feat = if (ca - pa).length_squared() <= (ca - pb).length_squared() {
                    1u16
                } else {
                    2u16
                };
                push_rounded_contact(out, ca, *ra, cb, *rb, feat);
            }
        }
        (
            Shape::Sphere { radius: rs },
            Shape::Capsule {
                half_height,
                radius: rc,
            },
        ) => {
            let (pa, pb) = capsule_segment(b, *half_height);
            let cp = closest_point_segment_point(pa, pb, a.pos);
            push_rounded_contact(out, a.pos, *rs, cp, *rc, 0);
        }
        (
            Shape::Capsule {
                half_height,
                radius: rc,
            },
            Shape::Sphere { radius: rs },
        ) => {
            let (pa, pb) = capsule_segment(a, *half_height);
            let cp = closest_point_segment_point(pa, pb, b.pos);
            push_rounded_contact(out, cp, *rc, b.pos, *rs, 0);
        }
        (
            Shape::Capsule {
                half_height,
                radius,
            },
            Shape::Box { half },
        ) => {
            out.extend(capsule_box(a, *half_height, *radius, b, *half));
        }
        (
            Shape::Box { half },
            Shape::Capsule {
                half_height,
                radius,
            },
        ) => {
            for mut p in capsule_box(b, *half_height, *radius, a, *half) {
                p.normal = -p.normal;
                std::mem::swap(&mut p.point1, &mut p.point2);
                out.push(p);
            }
        }
        (Shape::Box { .. }, Shape::Box { .. }) => out.extend(box_box(a, b)),
        _ => {
            // Капсула-бокс, всё с hull: GJK/EPA (см. gjk.rs).
            if let Some((n, pa, pb, pen)) = convex_shapes_contact(a, b) {
                out.push(ContactPoint {
                    point1: pa,
                    point2: pb,
                    normal: n,
                    penetration: pen.max(0.0),
                    feature: 0,
                });
            }
        }
    }
}

/// Сфера A против точного solid Cylinder/Cone B, включая внутренний
/// центр и все cap/side/edge области. У цилиндра ближайшая точка
/// определяется радиально и по высоте. У конуса задача сводится к
/// расстоянию в осевом 2D-сечении до образующей и основания.
fn sphere_round(center: Vec3, sphere_radius: f32, round: &Instance) -> Option<ContactPoint> {
    let local = round.rot.inverse() * (center - round.pos);
    let radial = Vec3::new(local.x, 0.0, local.z);
    let rho = radial.length();
    let axis = if rho > 1e-8 { radial / rho } else { Vec3::X };
    let (closest, inside) = match round.shape {
        Shape::Cylinder {
            half_height: hh,
            radius: r,
        } => {
            let hh = hh.max(0.0);
            let r = r.max(0.0);
            let inside = rho <= r && local.y.abs() <= hh;
            let closest = if inside {
                let side_gap = r - rho;
                let cap_gap = hh - local.y.abs();
                if side_gap <= cap_gap {
                    axis * r + Vec3::Y * local.y
                } else {
                    radial + Vec3::Y * if local.y >= 0.0 { hh } else { -hh }
                }
            } else {
                axis * rho.min(r) + Vec3::Y * local.y.clamp(-hh, hh)
            };
            (closest, inside)
        }
        Shape::Cone {
            half_height: hh,
            radius: r,
        } => {
            let hh = hh.max(0.0);
            let r = r.max(0.0);
            let dr = r;
            let dy = -2.0 * hh;
            let t =
                ((rho * dr + (local.y - hh) * dy) / (dr * dr + dy * dy).max(1e-12)).clamp(0.0, 1.0);
            let side_rho = r * t;
            let side_y = hh - 2.0 * hh * t;
            let side = axis * side_rho + Vec3::Y * side_y;
            let base = axis * rho.min(r) - Vec3::Y * hh;
            let closest = if (side - local).length_squared() <= (base - local).length_squared() {
                side
            } else {
                base
            };
            let inside = hh > 0.0
                && local.y >= -hh
                && local.y <= hh
                && rho <= r * (hh - local.y) / (2.0 * hh);
            (closest, inside)
        }
        _ => return None,
    };
    let offset = closest - local;
    let dist = offset.length();
    let exit_dir = if dist > 1e-8 { offset / dist } else { Vec3::Y };
    let normal = round.rot * if inside { -exit_dir } else { exit_dir };
    let penetration = if inside {
        sphere_radius + dist
    } else {
        sphere_radius - dist
    };
    if penetration <= 0.0 {
        return None;
    }
    Some(ContactPoint {
        point1: center + normal * sphere_radius,
        point2: round.to_world(closest),
        normal,
        penetration,
        feature: 0,
    })
}

/// Опорные точки капсулы как отрезок (мировые координаты концов).
fn capsule_segment(inst: &Instance, half_height: f32) -> (Vec3, Vec3) {
    let axis = inst.to_world_dir(Vec3::Y);
    let c = inst.pos;
    (c - axis * half_height, c + axis * half_height)
}

/// Контакт двух «скруглённых точек»: ca — центр/точка на A с радиусом
/// ra, cb — на B с радиусом rb. Нормаль из A в B. `feature` — признак
/// для warm starting (В2-13: концы капсульных сегментов получают
/// стабильные id 1/2, одиночные точки — 3 или 0).
fn push_rounded_contact(
    out: &mut Vec<ContactPoint>,
    ca: Vec3,
    ra: f32,
    cb: Vec3,
    rb: f32,
    feature: u16,
) {
    let dv = cb - ca;
    let dist = dv.length();
    let pen = ra + rb - dist;
    if pen < 0.0 {
        return;
    }
    let n = if dist > 1e-6 { dv / dist } else { Vec3::Y };
    out.push(ContactPoint {
        point1: ca + n * ra,
        point2: cb - n * rb,
        normal: n,
        penetration: pen,
        feature,
    });
}

/// Ближайшая точка отрезка к точке.
fn closest_point_segment_point(p1: Vec3, q1: Vec3, p: Vec3) -> Vec3 {
    let d = q1 - p1;
    let l2 = d.length_squared();
    if l2 < 1e-12 {
        return p1;
    }
    let t = ((p - p1).dot(d) / l2).clamp(0.0, 1.0);
    p1 + d * t
}

fn sphere_sphere(c1: Vec3, r1: f32, c2: Vec3, r2: f32) -> Option<ContactPoint> {
    let dv = c2 - c1;
    let dist = dv.length();
    let pen = r1 + r2 - dist;
    if pen < 0.0 {
        return None;
    }
    let n = if dist > 1e-6 { dv / dist } else { Vec3::Y };
    Some(ContactPoint {
        point1: c1 + n * r1,
        point2: c2 - n * r2,
        normal: n,
        penetration: pen,
        feature: 0,
    })
}

/// Сфера (центр c, радиус r) против oriented box (инстанс b). Контакт
/// «из сферы (A) в бокс (B)»: нормаль от сферы к боксу.
fn sphere_box(c: Vec3, r: f32, b: &Instance, half: Vec3) -> Option<ContactPoint> {
    let inv = b.rot.inverse();
    let cl = inv * (c - b.pos);
    let clamped = cl.clamp(-half, half);
    let dv = cl - clamped;
    let dist2 = dv.length_squared();
    if dist2 > 1e-12 {
        // Центр снаружи бокса.
        let dist = dist2.sqrt();
        if dist >= r {
            return None;
        }
        let n_local = dv / dist; // из бокса в сферу
        return Some(ContactPoint {
            point1: c - b.to_world_dir(n_local) * r,
            point2: b.to_world(clamped),
            // Конвенция «из A (сфера) в B (бокс)»: против n_local.
            normal: b.to_world_dir(-n_local),
            penetration: r - dist,
            feature: 0,
        });
    }
    // Центр внутри: выход через ближайшую грань.
    let exit = half - cl.abs();
    let axis = if exit.x <= exit.y && exit.x <= exit.z {
        0usize
    } else if exit.y <= exit.z {
        1usize
    } else {
        2usize
    };
    let sign = if cl[axis] >= 0.0 { 1.0 } else { -1.0 };
    let mut n_local = Vec3::ZERO;
    n_local[axis] = sign;
    let mut face = clamped;
    face[axis] = sign * half[axis];
    Some(ContactPoint {
        point1: c - b.to_world_dir(n_local) * r,
        point2: b.to_world(face),
        normal: b.to_world_dir(-n_local),
        penetration: r + exit[axis],
        feature: 0,
    })
}

/// Капсула (A) против oriented box (B): специализированный тест
/// (как CollideCapsuleBox в Jolt — GJK на мелких проникновениях даёт
/// неустойчивые диагональные нормали, для капсулы на полу это заметно
/// как дрожание/провал). Ближайшая пара «сегмент-бокс» ищется
/// фикс-поинтом (проекция-кламп, 6 итераций — сходится для выпуклых,
/// детерминировано). Контакты «из капсулы в бокс».
///
/// В2-13: если нормаль перпендикулярна оси капсулы (|n·axis| < 0.34 —
/// касание вдоль образующей), контакт расширяется до ОБОИХ концов
/// сегмента: каждый конец проецируется на бокс вдоль нормали (slab-
/// метод), точка рождается со своей глубиной (pen = radius − t_enter).
/// Одна точечная опора не держала крен — лежачая капсула при
/// опрокидывании «клинила» точкой в пол и проваливалась (находка
/// В2-12). Feature-id: 1/2 — концы сегмента (−hh/+hh, стабильны между
/// шагами), 3 — одиночная точка (торец/наклон/глубокое проникновение).
fn capsule_box(
    cap: &Instance,
    half_height: f32,
    radius: f32,
    bx: &Instance,
    half: Vec3,
) -> Vec<ContactPoint> {
    let inv = bx.rot.inverse();
    let seg_dir = inv * cap.to_world_dir(Vec3::Y);
    let seg_mid = inv * (cap.pos - bx.pos);
    let dseg = seg_dir * (2.0 * half_height);
    let p0 = seg_mid - seg_dir * half_height;
    let l2 = dseg.length_squared();
    let mut t = 0.5f32;
    let mut p = seg_mid;
    let mut q = seg_mid.clamp(-half, half);
    for _ in 0..6 {
        p = p0 + dseg * t;
        q = p.clamp(-half, half);
        if l2 > 1e-12 {
            t = ((q - p0).dot(dseg) / l2).clamp(0.0, 1.0);
        }
    }
    let mut out = Vec::new();
    let dv = p - q;
    let d2 = dv.length_squared();
    if d2 > 1e-12 {
        // Сегмент снаружи (или частично): расстояние до бокса.
        let d = d2.sqrt();
        if d >= radius {
            return out;
        }
        let n_local = dv / d; // из бокса в капсулу
        if n_local.dot(seg_dir).abs() < 0.34 {
            // Касание вдоль образующей: два конца сегмента против бокса.
            for (k, &end) in [p0, p0 + dseg].iter().enumerate() {
                if let Some(t_enter) = ray_enter_box(end, n_local, half) {
                    let pen = radius - t_enter;
                    if pen >= 0.0 {
                        out.push(ContactPoint {
                            point1: bx.to_world(end - n_local * radius),
                            point2: bx.to_world(end - n_local * t_enter),
                            normal: bx.to_world_dir(-n_local),
                            penetration: pen,
                            feature: 1 + k as u16,
                        });
                    }
                }
            }
            return out;
        }
        out.push(ContactPoint {
            point1: cap.to_world(p - n_local * radius),
            point2: bx.to_world(q),
            normal: bx.to_world_dir(-n_local),
            penetration: radius - d,
            feature: 3,
        });
        return out;
    }
    // Сегмент внутри бокса: выход через ближайшую грань от точки p.
    let exit = half - p.abs();
    let axis = if exit.x <= exit.y && exit.x <= exit.z {
        0usize
    } else if exit.y <= exit.z {
        1usize
    } else {
        2usize
    };
    let sign = if p[axis] >= 0.0 { 1.0 } else { -1.0 };
    let mut n_local = Vec3::ZERO;
    n_local[axis] = sign; // из бокса наружу (к капсуле)
    let mut face = p.clamp(-half, half);
    face[axis] = sign * half[axis];
    out.push(ContactPoint {
        point1: cap.to_world(p - n_local * radius),
        point2: bx.to_world(face),
        normal: bx.to_world_dir(-n_local),
        penetration: radius + exit[axis],
        feature: 3,
    });
    out
}

/// Вход луча `origin − n·t` (t ≥ 0) в ось-выровненный бокс [-half,
/// half]³ (slab-метод): параметр ближайшего пересечения или None при
/// промахе. Нормаль единичная, не обязана быть осью.
fn ray_enter_box(origin: Vec3, n: Vec3, half: Vec3) -> Option<f32> {
    let mut t_enter = 0.0f32;
    let mut t_exit = f32::MAX;
    for k in 0..3 {
        if n[k].abs() < 1e-9 {
            if origin[k] < -half[k] || origin[k] > half[k] {
                return None;
            }
        } else {
            // Параметры пересечения с гранями −h и +h по оси k.
            let t1 = (-half[k] - origin[k]) / (-n[k]);
            let t2 = (half[k] - origin[k]) / (-n[k]);
            let (near, far) = if t1 < t2 { (t1, t2) } else { (t2, t1) };
            t_enter = t_enter.max(near);
            t_exit = t_exit.min(far);
            if t_enter > t_exit {
                return None;
            }
        }
    }
    Some(t_enter.max(0.0))
}

/// Оси бока (колонки матрицы поворота).
fn box_axes(rot: Quat) -> [Vec3; 3] {
    let m = Mat3::from_quat(rot);
    [m.x_axis, m.y_axis, m.z_axis]
}

/// Четыре вершины грани бокса (порядок — обход вокруг нормали грани,
/// достаточный для Sutherland–Hodgman на выпуклом полигоне).
fn box_face_verts(center: Vec3, axes: &[Vec3; 3], half: Vec3, axis: usize, sign: f32) -> [Vec3; 4] {
    let (u, v) = match axis {
        0 => (1usize, 2usize),
        1 => (0, 2),
        _ => (0, 1),
    };
    let face_c = center + axes[axis] * (half[axis] * sign);
    let (su, sv) = if sign > 0.0 {
        (1.0f32, 1.0f32)
    } else {
        (1.0f32, -1.0f32)
    };
    [
        face_c + axes[u] * (half[u] * su) + axes[v] * (half[v] * sv),
        face_c - axes[u] * (half[u] * su) + axes[v] * (half[v] * sv),
        face_c - axes[u] * (half[u] * su) - axes[v] * (half[v] * sv),
        face_c + axes[u] * (half[u] * su) - axes[v] * (half[v] * sv),
    ]
}

/// Клиппинг выпуклого полигона плоскостью: оставляем точки с
/// n·(p − point_on_plane) ≤ 0 (точки «под» плоскостью) + точки
/// пересечения рёбер.
fn clip_polygon(verts: &[Vec3], n: Vec3, point_on_plane: Vec3) -> Vec<Vec3> {
    let mut out = Vec::with_capacity(verts.len() + 1);
    for i in 0..verts.len() {
        let cur = verts[i];
        let prev = verts[(i + verts.len() - 1) % verts.len()];
        let d_cur = n.dot(cur - point_on_plane);
        let d_prev = n.dot(prev - point_on_plane);
        if d_cur <= 0.0 {
            if d_prev > 0.0 {
                let t = d_prev / (d_prev - d_cur);
                out.push(prev + (cur - prev) * t);
            }
            out.push(cur);
        } else if d_prev <= 0.0 {
            let t = d_prev / (d_prev - d_cur);
            out.push(prev + (cur - prev) * t);
        }
    }
    out
}

/// OBB-OBB: SAT по 15 осям; грань-грань — клиппинг грани (как Jolt
/// BoxBox); ребро-ребро — ближайшие точки рёбер. Контакты в конвенции
/// «из A в B».
fn box_box(a: &Instance, b: &Instance) -> Vec<ContactPoint> {
    let (ha, hb) = match (a.shape, b.shape) {
        (Shape::Box { half: ha }, Shape::Box { half: hb }) => (*ha, *hb),
        _ => return Vec::new(),
    };
    let ua = box_axes(a.rot);
    let ub = box_axes(b.rot);
    let t = b.pos - a.pos;

    // Результат SAT: ось (из A в B), глубина по оси, вид признака.
    struct Sat {
        axis: Vec3,
        overlap: f32,
        kind: u8, // 0 = грань A, 1 = грань B, 2 = ребро-ребро
    }
    let mut best = Sat {
        axis: Vec3::ZERO,
        overlap: f32::INFINITY,
        kind: 0,
    };

    let test = |axis: Vec3, kind: u8, best: &mut Sat| -> bool {
        let len = axis.length();
        if len < 1e-6 {
            return true; // параллельные оси — не свидетель
        }
        let n = axis / len;
        let ra = ha.x * n.dot(ua[0]).abs() + ha.y * n.dot(ua[1]).abs() + ha.z * n.dot(ua[2]).abs();
        let rb = hb.x * n.dot(ub[0]).abs() + hb.y * n.dot(ub[1]).abs() + hb.z * n.dot(ub[2]).abs();
        let dist = t.dot(n).abs();
        let overlap = ra + rb - dist;
        if overlap < 0.0 {
            return false; // разделены по этой оси
        }
        if overlap < best.overlap {
            best.overlap = overlap;
            best.axis = if t.dot(n) >= 0.0 { n } else { -n };
            best.kind = kind;
        }
        true
    };

    for &axis in &ua {
        if !test(axis, 0, &mut best) {
            return Vec::new();
        }
    }
    for &axis in &ub {
        if !test(axis, 1, &mut best) {
            return Vec::new();
        }
    }
    for &axis_a in &ua {
        for &axis_b in &ub {
            if !test(axis_a.cross(axis_b), 2, &mut best) {
                return Vec::new();
            }
        }
    }

    if best.kind == 2 {
        // Ребро-ребро: ось — кросс пары (ua[ei] × ub[ej]); восстанавливаем
        // пару по максимальной согласованности с выигравшей осью.
        let n = best.axis;
        let (mut ei, mut ej) = (0usize, 0usize);
        let mut best_match = 0.0f32;
        for (i, &axis_a) in ua.iter().enumerate() {
            for (j, &axis_b) in ub.iter().enumerate() {
                let d = axis_a.cross(axis_b).normalize_or_zero().dot(n).abs();
                if d > best_match {
                    best_match = d;
                    ei = i;
                    ej = j;
                }
            }
        }
        let edge_a = box_edge(a.pos, &ua, ha, ei, b.pos);
        let edge_b = box_edge(b.pos, &ub, hb, ej, a.pos);
        let (pa, pb) = closest_point_segment_segment(edge_a.0, edge_a.1, edge_b.0, edge_b.1);
        let mut n2 = (pb - pa).normalize_or_zero();
        if n2.length_squared() < 1e-8 {
            n2 = n;
        }
        if n2.dot(n) < 0.0 {
            n2 = -n2;
        }
        return vec![ContactPoint {
            point1: pa,
            point2: pb,
            normal: n2,
            penetration: best.overlap,
            feature: 4,
        }];
    }

    // Грань-грань: эталон — чей ящик дал ось. best.axis — из A в B.
    let n_ab = best.axis;
    let (ref_is_a, ref_c, ref_axes, ref_half, inc_c, inc_axes, inc_half) = if best.kind == 0 {
        (true, a.pos, ua, ha, b.pos, ub, hb)
    } else {
        (false, b.pos, ub, hb, a.pos, ua, ha)
    };
    // Нормаль эталонной грани (из эталона в падающий ящик).
    let n_ref = if ref_is_a { n_ab } else { -n_ab };
    let axis = if n_ref.dot(ref_axes[0]).abs() > 0.9 {
        0usize
    } else if n_ref.dot(ref_axes[1]).abs() > 0.9 {
        1
    } else {
        2
    };
    let s = if n_ref.dot(ref_axes[axis]) >= 0.0 {
        1.0f32
    } else {
        -1.0
    };
    let ref_normal = ref_axes[axis] * s;
    let ref_face = box_face_verts(ref_c, &ref_axes, ref_half, axis, s);
    let ref_plane_point = ref_face[0];

    // Падающая грань: самая антипараллельная n_ref.
    let (inc_axis, inc_sign) = {
        let mut best_i = 0usize;
        let mut best_s = 1.0f32;
        let mut best_d = f32::INFINITY;
        for (i, &axis) in inc_axes.iter().enumerate() {
            for &sg in &[1.0f32, -1.0] {
                let d = n_ref.dot(axis) * sg;
                if d < best_d {
                    best_d = d;
                    best_i = i;
                    best_s = sg;
                }
            }
        }
        (best_i, best_s)
    };
    let inc_verts = box_face_verts(inc_c, &inc_axes, inc_half, inc_axis, inc_sign).to_vec();

    // Клиппим падающий полигон боковыми плоскостями грани эталона:
    // для осей u, v оставляем проекции внутри ±half эталона.
    let (u, v) = match axis {
        0 => (1usize, 2usize),
        1 => (0, 2),
        _ => (0, 1),
    };
    let mut poly = inc_verts;
    for side_axis in [u, v] {
        let an = ref_axes[side_axis];
        let lo = ref_c.dot(an) - ref_half[side_axis];
        let hi = ref_c.dot(an) + ref_half[side_axis];
        // an·p ≤ hi  ⇔  (−an)·(p − an·hi) ≥ 0 … клиппим «снизу» и «сверху».
        poly = clip_polygon(&poly, an, an * hi);
        poly = clip_polygon(&poly, -an, an * lo);
    }

    let mut contacts = Vec::new();
    for (fi, vert) in poly.iter().enumerate() {
        let signed = ref_normal.dot(*vert - ref_plane_point);
        if signed <= 0.0 && contacts.len() < 4 {
            let point_on_ref = *vert - ref_normal * signed;
            // Пересборка в конвенцию A→B.
            let (p1, p2) = if ref_is_a {
                (point_on_ref, *vert)
            } else {
                (*vert, point_on_ref)
            };
            contacts.push(ContactPoint {
                point1: p1,
                point2: p2,
                normal: n_ab,
                penetration: -signed,
                feature: fi as u16,
            });
        }
    }
    contacts
}

/// Ребро бокса вдоль оси `axis`, со смещением двух других осей
/// в сторону точки `toward`.
fn box_edge(center: Vec3, axes: &[Vec3; 3], half: Vec3, axis: usize, toward: Vec3) -> (Vec3, Vec3) {
    let (u, v) = match axis {
        0 => (1usize, 2usize),
        1 => (0, 2),
        _ => (0, 1),
    };
    let su = if (toward - center).dot(axes[u]) >= 0.0 {
        1.0f32
    } else {
        -1.0
    };
    let sv = if (toward - center).dot(axes[v]) >= 0.0 {
        1.0f32
    } else {
        -1.0
    };
    let c = center + axes[u] * (half[u] * su) + axes[v] * (half[v] * sv);
    (c - axes[axis] * half[axis], c + axes[axis] * half[axis])
}

/// Число граней прокси цилиндра/конуса.
const ROUND_PROXY_SIDES: u32 = 12;

// Кэш неизменяемой proxy-геометрии на рабочий поток narrow phase.
// В отличие от глобального mutex не сериализует параллельные острова;
// идентичные размеры переиспользуют один и тот же BVH.
thread_local! {
    static PROXY_MESHES: std::cell::RefCell<std::collections::BTreeMap<(u8, u32, u32, u32), std::sync::Arc<crate::mesh::TriMesh>>> =
        std::cell::RefCell::new(std::collections::BTreeMap::new());
}

fn collision_proxy(shape: &Shape) -> std::sync::Arc<crate::mesh::TriMesh> {
    let key = match shape {
        Shape::Box { half } => (0, half.x.to_bits(), half.y.to_bits(), half.z.to_bits()),
        Shape::Cylinder {
            half_height,
            radius,
        } => (1, half_height.to_bits(), radius.to_bits(), 0),
        Shape::Cone {
            half_height,
            radius,
        } => (2, half_height.to_bits(), radius.to_bits(), 0),
        _ => unreachable!("proxy only for Box, Cylinder or Cone"),
    };
    PROXY_MESHES.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(found) = cache.get(&key) {
            return std::sync::Arc::clone(found);
        }
        // Ограничиваем память при потоковом импорте форм разных размеров.
        if cache.len() >= 256 {
            cache.clear();
        }
        let (verts, tris) = match shape {
            Shape::Box { half } => crate::mesh::box_trimesh([0.0; 3], [half.x, half.y, half.z]),
            Shape::Cylinder {
                half_height,
                radius,
            } => crate::mesh::cylinder_trimesh(*half_height, *radius, ROUND_PROXY_SIDES),
            Shape::Cone {
                half_height,
                radius,
            } => crate::mesh::cone_trimesh(*half_height, *radius, ROUND_PROXY_SIDES),
            _ => unreachable!(),
        };
        let proxy = std::sync::Arc::new(crate::mesh::TriMesh::new(verts, tris));
        cache.insert(key, std::sync::Arc::clone(&proxy));
        proxy
    })
}

/// Формы с плоскими торцевыми гранями (цилиндр/конус/hull) в паре с
/// любой формой. Бокс-участник проксируется СВОИМ тримешем: пер-плоскостная
/// глубина ветки «треугольник-конвекс» считается опорой конвекса, и большой
/// бокс даёт мусорные боковые контакты о стены цилиндра; здесь конвекс —
/// маленькая круглая форма/оболочка, а боковые грани бокса далеко
/// (GJK-расстояние отсекает). Остальные формы (сфера/капсула/hull/вторая
/// круглая) — прокси круглой стороны. Масштабно большая hull-опора под
/// цилиндром даст тот же мусор — COLS-прокси мелкие, не встречается.
fn collide_round_pair(a: &Instance, b: &Instance, out: &mut Vec<ContactPoint>) {
    match (a.shape, b.shape) {
        // mesh=бокс(A), конвекс=круглая/hull(B): нормаль из A в B.
        (Shape::Box { .. }, Shape::Cylinder { .. } | Shape::Cone { .. } | Shape::Hull { .. }) => {
            let proxy = collision_proxy(a.shape);
            collide_mesh_convex(&proxy, a, b, true, out);
        }
        // mesh=бокс(B), конвекс=круглая/hull(A): mesh_is_a=false разворачивает
        // нормаль в конвенцию «из A в B».
        (Shape::Cylinder { .. } | Shape::Cone { .. } | Shape::Hull { .. }, Shape::Box { .. }) => {
            let proxy = collision_proxy(b.shape);
            collide_mesh_convex(&proxy, b, a, false, out);
        }
        (Shape::Cylinder { .. } | Shape::Cone { .. }, _) => collide_round_proxy(a, b, true, out),
        (_, Shape::Cylinder { .. } | Shape::Cone { .. }) => collide_round_proxy(b, a, false, out),
        _ => unreachable!("collide_round_pair без круглой формы"),
    }
}

/// Круглая форма как прокси-тримеш против собеседника: round — инстанс
/// цилиндра/конуса, other — второй участник пары.
fn collide_round_proxy(
    round: &Instance,
    other: &Instance,
    round_is_a: bool,
    out: &mut Vec<ContactPoint>,
) {
    let proxy = collision_proxy(round.shape);
    collide_mesh_convex(&proxy, round, other, round_is_a, out);
}

/// GJK-контакт двух выпуклых инстансов (капсула-бокс, hull-*).
fn convex_shapes_contact(a: &Instance, b: &Instance) -> Option<(Vec3, Vec3, Vec3, f32)> {
    let sa = |d: Vec3| a.shape.support(d);
    let sb = |d: Vec3| b.shape.support(d);
    convex_contact(&sa, &sb, a.pos, a.rot, b.pos, b.rot)
}

/// Меш против выпуклого: треугольники из BVH против примитива.
/// mesh_is_a — меш принадлежит телу A (иначе B): влияет на знак нормали.
fn collide_mesh_convex(
    mesh: &crate::mesh::TriMesh,
    mesh_inst: &Instance,
    convex: &Instance,
    mesh_is_a: bool,
    out: &mut Vec<ContactPoint>,
) {
    // Мировой AABB выпуклого → консервативный AABB в локали меша.
    let cbounds = convex
        .shape
        .local_bounds()
        .transformed(convex.rot, convex.pos);
    let inv = mesh_inst.rot.inverse();
    let mut local_aabb = Aabb::invalid();
    for i in 0..8 {
        let corner = Vec3::new(
            if i & 1 == 0 {
                cbounds.min.x
            } else {
                cbounds.max.x
            },
            if i & 2 == 0 {
                cbounds.min.y
            } else {
                cbounds.max.y
            },
            if i & 3 == 0 {
                cbounds.min.z
            } else {
                cbounds.max.z
            },
        );
        local_aabb.include_point(inv * (corner - mesh_inst.pos));
    }

    // Опора выпуклого в локали меша (для GJK-пути бокс/hull).
    let convex_support_local = |d: Vec3| -> Vec3 {
        let d_world = mesh_inst.to_world_dir(d);
        let d_conv = convex.rot.inverse() * d_world;
        let p_conv = convex.shape.support(d_conv);
        let p_world = convex.rot * p_conv + convex.pos;
        inv * (p_world - mesh_inst.pos)
    };

    match convex.shape {
        Shape::Capsule {
            half_height,
            radius,
        } => {
            let axis_l = inv * (convex.rot * Vec3::Y);
            let cl = inv * (convex.pos - mesh_inst.pos);
            let p1 = cl - axis_l * *half_height;
            let p2 = cl + axis_l * *half_height;
            mesh.for_each_triangle_overlapping(&local_aabb, |_, tri| {
                let (s_pt, t_pt) = closest_point_segment_triangle(p1, p2, tri[0], tri[1], tri[2]);
                let dv = s_pt - t_pt;
                let dist = dv.length();
                if dist >= *radius {
                    return true;
                }
                let n_local = if dist > 1e-6 {
                    dv / dist
                } else {
                    (tri[1] - tri[0]).cross(tri[2] - tri[0]).normalize_or_zero()
                };
                let n_world = mesh_inst.to_world_dir(n_local);
                let (n, p1w, p2w) = if mesh_is_a {
                    (
                        n_world,
                        mesh_inst.to_world(t_pt),
                        mesh_inst.to_world(s_pt - n_local * *radius),
                    )
                } else {
                    (
                        -n_world,
                        mesh_inst.to_world(s_pt - n_local * *radius),
                        mesh_inst.to_world(t_pt),
                    )
                };
                out.push(ContactPoint {
                    point1: p1w,
                    point2: p2w,
                    normal: n,
                    penetration: *radius - dist,
                    feature: 0,
                });
                true
            });
        }
        Shape::Sphere { radius } => {
            let cl = inv * (convex.pos - mesh_inst.pos);
            mesh.for_each_triangle_overlapping(&local_aabb, |_, tri| {
                let t_pt = closest_point_triangle(cl, tri[0], tri[1], tri[2]);
                let dv = cl - t_pt;
                let dist = dv.length();
                if dist >= *radius {
                    return true;
                }
                let n_local = if dist > 1e-6 {
                    dv / dist
                } else {
                    (tri[1] - tri[0]).cross(tri[2] - tri[0]).normalize_or_zero()
                };
                let n_world = mesh_inst.to_world_dir(n_local);
                let (n, p1w, p2w) = if mesh_is_a {
                    (
                        n_world,
                        mesh_inst.to_world(t_pt),
                        mesh_inst.to_world(cl - n_local * *radius),
                    )
                } else {
                    (
                        -n_world,
                        mesh_inst.to_world(cl - n_local * *radius),
                        mesh_inst.to_world(t_pt),
                    )
                };
                out.push(ContactPoint {
                    point1: p1w,
                    point2: p2w,
                    normal: n,
                    penetration: *radius - dist,
                    feature: 0,
                });
                true
            });
        }
        _ => {
            // Бокс/hull/цилиндр/конус против треугольника: GJK-расстояние; при
            // пересечении — плоскость треугольника с опорной точкой
            // выпуклого по −n (вырожденный тетраэдр для EPA не нужен).
            mesh.for_each_triangle_overlapping(&local_aabb, |_, tri| {
                let tri_support = |d: Vec3| -> Vec3 {
                    let mut best = tri[0];
                    let mut bd = tri[0].dot(d);
                    for &p in &tri[1..] {
                        let dp = p.dot(d);
                        if dp > bd {
                            bd = dp;
                            best = p;
                        }
                    }
                    best
                };
                // GJK на мелкой глубине честно рапортует Separated —
                // принимаем и пересечение, и «почти касание» (margin).
                // Цилиндр/конус на плоской грани — известный обманщик
                // GJK (около-параллельные грани): дополнительно допускаем
                // по пересечению AABB треугольника с AABB конвекса —
                // глубинный тест по плоскости дальние отсечёт.
                let near = match gjk_closest(&convex_support_local, &tri_support) {
                    GjkResult::Intersecting => true,
                    GjkResult::Separated { distance, .. } => {
                        if distance < 0.01 {
                            true
                        } else {
                            matches!(
                                convex.shape,
                                Shape::Cylinder { .. } | Shape::Cone { .. } | Shape::Hull { .. }
                            ) && {
                                let mut ta = Aabb::invalid();
                                for p in tri {
                                    ta.include_point(p);
                                }
                                ta.overlaps(&local_aabb)
                            }
                        }
                    }
                };
                if near {
                    let mut n_local = (tri[1] - tri[0]).cross(tri[2] - tri[0]).normalize_or_zero();
                    if n_local.length_squared() < 1e-8 {
                        return true; // вырожденный треугольник
                    }
                    // Ориентируем от меша к выпуклому.
                    let cl = inv * (convex.pos - mesh_inst.pos);
                    if n_local.dot(cl) < 0.0 {
                        n_local = -n_local;
                    }
                    let deep_local = convex_support_local(-n_local);
                    let signed = n_local.dot(deep_local - tri[0]);
                    // Глубина > 0 — реальное проникновение; в пределах
                    // margin (0.01) — касание с нулевой глубиной: тело
                    // зависает на зазоре, не проваливаясь на разгоне
                    // (как CONTACT_MARGIN у выпуклых пар).
                    if signed < 0.01 {
                        let pen = (-signed).max(0.0);
                        if pen > 1e-4 || signed > 0.0 {
                            let n_world = mesh_inst.to_world_dir(n_local);
                            let deep_world = mesh_inst.to_world(deep_local);
                            let (n, p1w, p2w) = if mesh_is_a {
                                (n_world, deep_world - n_world * signed.min(0.0), deep_world)
                            } else {
                                (-n_world, deep_world, deep_world - n_world * signed.min(0.0))
                            };
                            out.push(ContactPoint {
                                point1: p1w,
                                point2: p2w,
                                normal: n,
                                penetration: pen,
                                feature: 0,
                            });
                        }
                    }
                }
                // Edge-edge контакты (В2-5, бокс): одна точка по нормали
                // грани нестабильна на рёбрах и тонких стенах — добавляем
                // ближайшие пары «ребро бокса — ребро треугольника» в
                // пределах маржи (как CONTACT_MARGIN у выпуклых пар).
                if let Shape::Box { half } = convex.shape {
                    let lp = inv * (convex.pos - mesh_inst.pos);
                    let lr = inv * convex.rot;
                    for (e0, e1) in box_local_edges(*half) {
                        let (b0, b1) = (lr * e0 + lp, lr * e1 + lp);
                        for te in 0..3 {
                            let (t0, t1) = (tri[te], tri[(te + 1) % 3]);
                            let (s, tt) = closest_point_segment_segment(b0, b1, t0, t1);
                            let dv = s - tt;
                            let dist = dv.length();
                            if dist >= 0.01 {
                                continue;
                            }
                            let mut n_local = if dist > 1e-6 {
                                dv / dist
                            } else {
                                (tri[1] - tri[0]).cross(tri[2] - tri[0]).normalize_or_zero()
                            };
                            // Ориентация от меша к выпуклому (как у грани).
                            if n_local.dot(lp - tt) < 0.0 {
                                n_local = -n_local;
                            }
                            let n_world = mesh_inst.to_world_dir(n_local);
                            let (n, p1w, p2w) = if mesh_is_a {
                                (n_world, mesh_inst.to_world(tt), mesh_inst.to_world(s))
                            } else {
                                (-n_world, mesh_inst.to_world(s), mesh_inst.to_world(tt))
                            };
                            out.push(ContactPoint {
                                point1: p1w,
                                point2: p2w,
                                normal: n,
                                penetration: (0.01 - dist).max(0.0),
                                feature: 8 + te as u16,
                            });
                        }
                    }
                }
                true
            });
        }
    }
}

/// 12 рёбер бокса в локале (полуразмеры) — для edge-edge против
/// треугольников меша (В2-5).
fn box_local_edges(h: Vec3) -> [(Vec3, Vec3); 12] {
    let c = |sx: f32, sy: f32, sz: f32| Vec3::new(sx * h.x, sy * h.y, sz * h.z);
    [
        (c(-1.0, -1.0, -1.0), c(1.0, -1.0, -1.0)),
        (c(-1.0, 1.0, -1.0), c(1.0, 1.0, -1.0)),
        (c(-1.0, -1.0, 1.0), c(1.0, -1.0, 1.0)),
        (c(-1.0, 1.0, 1.0), c(1.0, 1.0, 1.0)),
        (c(-1.0, -1.0, -1.0), c(-1.0, 1.0, -1.0)),
        (c(1.0, -1.0, -1.0), c(1.0, 1.0, -1.0)),
        (c(-1.0, -1.0, 1.0), c(-1.0, 1.0, 1.0)),
        (c(1.0, -1.0, 1.0), c(1.0, 1.0, 1.0)),
        (c(-1.0, -1.0, -1.0), c(-1.0, -1.0, 1.0)),
        (c(1.0, -1.0, -1.0), c(1.0, -1.0, 1.0)),
        (c(-1.0, 1.0, -1.0), c(-1.0, 1.0, 1.0)),
        (c(1.0, 1.0, -1.0), c(1.0, 1.0, 1.0)),
    ]
}

/// Публичный хелпер для контроллера персонажа: капсула (вертикальная,
/// в позиции pos) против тела. Контакты в конвенции «капсула = A,
/// тело = B»: normal из капсулы в тело, penetration > 0. Сенсорное
/// тело контроллеру не препятствует (как в Jolt).
pub fn capsule_vs_body(
    capsule: &Shape,
    capsule_pos: Vec3,
    body_shape: &Shape,
    body_pos: Vec3,
    body_rot: Quat,
    body_is_sensor: bool,
) -> Vec<ContactPoint> {
    if body_is_sensor {
        return Vec::new();
    }
    let ia = Instance {
        shape: capsule,
        pos: capsule_pos,
        rot: Quat::IDENTITY,
    };
    let ib = Instance {
        shape: body_shape,
        pos: body_pos,
        rot: body_rot,
    };
    let mut out = Vec::new();
    collide_shapes(&ia, &ib, 0, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Quat;

    fn inst(shape: &Shape, pos: Vec3) -> Instance<'_> {
        Instance {
            shape,
            pos,
            rot: Quat::IDENTITY,
        }
    }

    #[test]
    fn nested_compound_more_than_four_levels_collides() {
        let mut nested = Shape::Sphere { radius: 0.5 };
        for _ in 0..10 {
            nested = Shape::Compound {
                children: vec![crate::shapes::CompoundChild {
                    rotation: Quat::IDENTITY,
                    translation: Vec3::ZERO,
                    shape: nested,
                }],
            };
        }
        let bx = Shape::Box {
            half: Vec3::splat(1.0),
        };
        let mut contacts = Vec::new();
        collide_shapes(
            &inst(&nested, Vec3::new(0.0, 1.3, 0.0)),
            &inst(&bx, Vec3::ZERO),
            0,
            &mut contacts,
        );
        assert!(!contacts.is_empty(), "вложенность 10 не отсекает касания");
    }

    #[test]
    fn sparse_compound_pairs_preserve_exact_contact() {
        use crate::shapes::CompoundChild;

        let leaf = Shape::Box {
            half: Vec3::splat(0.5),
        };
        let far = |pos: Vec3| CompoundChild {
            shape: leaf.clone(),
            translation: pos,
            rotation: Quat::IDENTITY,
        };
        // Большая часть комбинаций не имеет общих AABB. Одна
        // физическая пара должна дать те же контакты, что и 2 бокса.
        let a = Shape::Compound {
            children: vec![
                far(Vec3::new(-100.0, 0.0, 0.0)),
                far(Vec3::ZERO),
                far(Vec3::new(100.0, 0.0, 0.0)),
            ],
        };
        let b = Shape::Compound {
            children: vec![
                far(Vec3::new(-150.0, 0.0, 0.0)),
                far(Vec3::new(0.0, 0.9, 0.0)),
                far(Vec3::new(150.0, 0.0, 0.0)),
            ],
        };
        let mut compound_contacts = Vec::new();
        collide_shapes(
            &inst(&a, Vec3::ZERO),
            &inst(&b, Vec3::ZERO),
            0,
            &mut compound_contacts,
        );
        let single = box_box(
            &inst(&leaf, Vec3::ZERO),
            &inst(&leaf, Vec3::new(0.0, 0.9, 0.0)),
        );
        assert_eq!(compound_contacts.len(), single.len());
        for (c, ref_c) in compound_contacts.iter().zip(single.iter()) {
            assert!((c.penetration - ref_c.penetration).abs() < 1e-4);
            assert!(c.normal.dot(ref_c.normal) > 0.999);
        }
    }

    #[test]
    fn rotated_nested_compound_keeps_contacts_after_bounds_pruning() {
        use crate::shapes::CompoundChild;

        let leaf = Shape::Box {
            half: Vec3::new(0.8, 0.2, 0.3),
        };
        let child = Shape::Compound {
            children: vec![CompoundChild {
                shape: leaf.clone(),
                translation: Vec3::ZERO,
                rotation: Quat::from_rotation_x(0.6),
            }],
        };
        let nested = Shape::Compound {
            children: vec![CompoundChild {
                shape: child,
                translation: Vec3::new(0.0, 0.0, 0.0),
                rotation: Quat::from_rotation_y(0.5),
            }],
        };
        // Совпадающие вложенный и обычный бокс должны пересекаться
        // после последовательной композиции вращений и AABB-отсечения.
        let mut contacts = Vec::new();
        let other = Shape::Box {
            half: Vec3::new(0.8, 0.2, 0.3),
        };
        collide_shapes(
            &inst(&nested, Vec3::ZERO),
            &inst(&other, Vec3::ZERO),
            0,
            &mut contacts,
        );
        assert!(!contacts.is_empty());
    }

    #[test]
    fn proxy_geometry_is_reused() {
        let shape = Shape::Cylinder {
            half_height: 0.5,
            radius: 0.75,
        };
        let one = collision_proxy(&shape);
        let two = collision_proxy(&shape);
        assert!(std::sync::Arc::ptr_eq(&one, &two), "BVH прокси кешируется");
    }

    #[test]
    fn exact_sphere_contacts_cylinder_and_cone_faces() {
        let cylinder = Shape::Cylinder {
            radius: 1.0,
            half_height: 1.0,
        };
        let cy = inst(&cylinder, Vec3::ZERO);
        let side = sphere_round(Vec3::new(1.2, 0.0, 0.0), 0.4, &cy).unwrap();
        assert!((side.penetration - 0.2).abs() < 1e-4);
        assert!(side.normal.dot(-Vec3::X) > 0.99);
        let cap = sphere_round(Vec3::new(0.0, 1.3, 0.0), 0.5, &cy).unwrap();
        assert!((cap.penetration - 0.2).abs() < 1e-4);
        assert!(cap.normal.dot(-Vec3::Y) > 0.99);
        let inside = sphere_round(Vec3::new(0.8, 0.0, 0.0), 0.4, &cy).unwrap();
        assert!((inside.penetration - 0.6).abs() < 1e-4);
        assert!(inside.normal.dot(-Vec3::X) > 0.99);
        assert!(sphere_round(Vec3::new(5.0, 0.0, 0.0), 0.4, &cy).is_none());

        let cone = Shape::Cone {
            radius: 1.0,
            half_height: 1.0,
        };
        let co = inst(&cone, Vec3::ZERO);
        let base = sphere_round(Vec3::new(1.2, -1.0, 0.0), 0.4, &co).unwrap();
        assert!((base.penetration - 0.2).abs() < 1e-4);
        assert!(base.normal.dot(-Vec3::X) > 0.99);
        let apex = sphere_round(Vec3::new(0.0, 1.2, 0.0), 0.3, &co).unwrap();
        assert!((apex.penetration - 0.1).abs() < 1e-4);
        assert!(apex.normal.dot(-Vec3::Y) > 0.99);
    }

    #[test]
    fn sphere_box_outside_and_inside() {
        let b = Shape::Box {
            half: Vec3::splat(0.5),
        };
        let bi = inst(&b, Vec3::ZERO);
        // Снаружи: сфера на 0.3 над верхней гранью (центр y=0.8, r=0.5).
        // Сфера = A, бокс = B: нормаль «из A в B» — вниз.
        let p = sphere_box(Vec3::new(0.0, 0.8, 0.0), 0.5, &bi, Vec3::splat(0.5)).expect("контакт");
        assert!(
            p.normal.dot(Vec3::Y) < -0.99,
            "нормаль от сферы к боксу вниз: {:?}",
            p.normal
        );
        assert!((p.penetration - 0.2).abs() < 1e-4, "pen={}", p.penetration);
        // Внутри: центр в нуле — ближайшая грань любая, pen = r + 0.5.
        let p = sphere_box(Vec3::ZERO, 0.5, &bi, Vec3::splat(0.5)).expect("контакт изнутри");
        assert!((p.penetration - 1.0).abs() < 1e-4, "pen={}", p.penetration);
        // Далеко — None.
        assert!(sphere_box(Vec3::new(0.0, 5.0, 0.0), 0.5, &bi, Vec3::splat(0.5)).is_none());
    }

    #[test]
    fn box_box_face_face_gives_contacts() {
        let a = Shape::Box {
            half: Vec3::splat(0.5),
        };
        let b = Shape::Box {
            half: Vec3::splat(0.5),
        };
        // Куб B на 0.1 ниже верха куба A: перекрытие по Y 0.1.
        let ai = inst(&a, Vec3::new(0.0, 0.0, 0.0));
        let bi = inst(&b, Vec3::new(0.1, 0.9, 0.05));
        let contacts = box_box(&ai, &bi);
        assert!(!contacts.is_empty(), "контакты есть");
        for c in &contacts {
            assert!(
                c.normal.dot(Vec3::Y) > 0.99,
                "нормаль из A в B вверх: {:?}",
                c.normal
            );
            assert!((c.penetration - 0.1).abs() < 1e-3, "pen={}", c.penetration);
        }
        assert!(
            contacts.len() >= 2,
            "грань-грань даёт площадной контакт: {}",
            contacts.len()
        );
    }

    #[test]
    fn box_box_edge_edge() {
        let a = Shape::Box {
            half: Vec3::splat(0.5),
        };
        // Поворот B на 45° вокруг Y со смещением — ребро-ребро.
        let ai = inst(&a, Vec3::ZERO);
        let b = Shape::Box {
            half: Vec3::splat(0.5),
        };
        let bi = Instance {
            shape: &b,
            pos: Vec3::new(0.0, 0.95, 0.0),
            rot: Quat::from_rotation_y(std::f32::consts::FRAC_PI_4),
        };
        let contacts = box_box(&ai, &bi);
        assert!(!contacts.is_empty(), "ребро-ребро контакт");
    }

    #[test]
    fn cylinder_box_shallow_penetration_contacts() {
        // Регрессия: голый GJK «разделяет» цилиндр и пол на мелком
        // проникновении крышки (плоские грани) — тело проваливалось
        // насквозь. Прокси-тримеш даёт устойчивый контакт с нормалью −Y.
        let floor = Shape::Box {
            half: Vec3::new(5.0, 0.5, 5.0),
        };
        let cyl = Shape::Cylinder {
            half_height: 0.5,
            radius: 0.5,
        };
        // Цилиндр = A чуть вдавлен (низ на −0.1 ниже топа пола y=0).
        let ai = inst(&cyl, Vec3::new(0.0, 0.4, 0.0));
        let bi = inst(&floor, Vec3::new(0.0, -0.5, 0.0));
        let mut out = Vec::new();
        collide_shapes(&ai, &bi, 0, &mut out);
        assert!(!out.is_empty(), "контакт цилиндр-пол есть");
        let c = out[0];
        assert!(
            c.normal.dot(Vec3::Y) < -0.9,
            "нормаль из цилиндра в пол вниз: {:?}",
            c.normal
        );
        assert!((c.penetration - 0.1).abs() < 0.03, "pen={}", c.penetration);
    }

    #[test]
    fn box_box_separated() {
        let a = Shape::Box {
            half: Vec3::splat(0.5),
        };
        let ai = inst(&a, Vec3::ZERO);
        let bi = inst(&a, Vec3::new(0.0, 3.0, 0.0));
        assert!(box_box(&ai, &bi).is_empty());
    }

    #[test]
    fn capsule_box_resting_contact_via_gjk() {
        let cap = Shape::Capsule {
            half_height: 0.5,
            radius: 0.4,
        };
        let bx = Shape::Box {
            half: Vec3::splat(2.0),
        };
        // Капсула чуть вдавлена в бокс (на 0.03): контакт через GJK/EPA.
        let ai = Instance {
            shape: &cap,
            pos: Vec3::new(0.0, 2.87, 0.0),
            rot: Quat::IDENTITY,
        };
        let bi = inst(&bx, Vec3::new(0.0, 0.0, 0.0));
        let mut out = Vec::new();
        collide_shapes(&ai, &bi, 0, &mut out);
        assert!(!out.is_empty(), "капсула касается бокса");
        let c = out[0];
        // Капсула = A над боксом = B: нормаль «из A в B» — вниз.
        assert!(
            c.normal.dot(Vec3::Y) < -0.9,
            "нормаль из капсулы в бокс вниз: {:?}",
            c.normal
        );
    }
}

#[cfg(test)]
mod capsule_stick_probe_tests {
    use super::*;

    /// Конфигурация из stick-пробы В2-10: капсула (hh=0.3, r=0.2) на
    /// высоте 0.9 над ступенью (топ 0.5) — pen должен быть ~0.1.
    #[test]
    fn capsule_over_step_top_contacts() {
        let capsule = Shape::Capsule {
            half_height: 0.3,
            radius: 0.2,
        };
        // Ступень 2: центр (0.6, 0.25), half (0.2, 0.25, 1.0) → топ y=0.5.
        let step = Shape::Box {
            half: Vec3::new(0.2, 0.25, 1.0),
        };
        for y in [0.9f32, 0.8125, 0.75] {
            let hits = capsule_vs_body(
                &capsule,
                Vec3::new(0.44, y, 0.0),
                &step,
                Vec3::new(0.6, 0.25, 0.0),
                Quat::IDENTITY,
                false,
            );
            println!("y={y}: {} контактов", hits.len());
            for p in &hits {
                println!("   n={:?} pen={:.4}", p.normal, p.penetration);
            }
            assert!(
                !hits.is_empty(),
                "капсула на y={y} должна касаться ступени (топ 0.5)"
            );
        }
    }
}
