//! CCD (В2-3): анти-тоннелинг для быстрых тел.
//!
//! Два механизма, как в плане фазы 1:
//! - Спекулятивные контакты: быстрый dynamic против ВЫПУКЛОЙ цели —
//!   консервативное продвижение GJK-кастом вдоль сдвига шага (v·dt).
//!   Контакт рождается с отрицательным проникновением (зазор = путь до
//!   касания): солвер разрешает сближение ровно на (зазор − slop) за шаг,
//!   тело долетает до стены и встаёт в этом же шаге, не пролетая сквозь.
//! - Clamping: быстрый dynamic против ТРИМЕША — субшаговый откат в
//!   интеграции позиций (меши непрактичны для GJK-каста; как в плане).
//!
//! Порог включения — сдвиг за шаг > CCD_MOTION_THRESHOLD (~15 м/с при
//! 60 Гц): медленнее за шаг не пролетает сквозь типовые стены.

use glam::{Quat, Vec3};

use crate::body::Body;
use crate::broad::BroadTree;
use crate::gjk::{convex_contact, gjk_closest, GjkResult};
use crate::narrow::{collide_pose_with_pose, ContactManifold, ContactPoint};
use crate::shapes::Shape;

/// Сдвиг за шаг (м), выше которого включается CCD-путь.
pub const CCD_MOTION_THRESHOLD: f32 = 0.25;
/// Скорость (м/с), ниже которой CCD-режим выключается (гистерезис).
pub const CCD_EXIT_SPEED: f32 = 1.5;
/// Капа итераций консервативного продвижения каста.
const CAST_MAX_ITER: usize = 12;
/// Зазор GJK, ниже которого каст считает формы касающимися (м).
const TOUCH_EPS: f32 = 1e-3;
/// Длина субшага отката против меш-целей (м).
pub const MESH_CLAMP_STEP: f32 = 0.15;
/// Максимум субшагов отката.
const MESH_CLAMP_MAX_SUBSTEPS: usize = 16;

/// Тело в CCD-режиме (гистерезис ccd.rs: включён порогом скорости,
/// выключен выходным порогом). Спящие тела шаг не проходят — флаг
/// их не касается.
pub fn needs_ccd(b: &Body, _dt: f32) -> bool {
    b.ccd_active
}

/// Скорость самой быстрой точки оболочки: линейная + вращательная
/// (|ω|·радиус описанной сферы bounds). В2-13: спинящаяся капсула бьёт
/// торцевой дугой со скоростью ω·hh — линейный |v| её не покрывает,
/// дуга «перепрыгивала» slop за шаг и пробивала пол.
pub fn hull_speed(b: &Body) -> f32 {
    let w = b.angular_velocity.length();
    if w < 1e-6 {
        return b.linear_velocity.length();
    }
    let bound_r = b.shape.local_bounds().half_extents().length() + b.center_of_mass_offset.length();
    b.linear_velocity.length() + w * bound_r
}

/// Спекулятивный сдвиг A к B с учётом вращения (В2-13): скорость точки
/// оболочки с максимальной проекцией на направление «на цель». Точка —
/// support-оболочки в направлении dir×ω (максимум линейной функции
/// r·(dir×ω) на выпуклой форме). При чисто поступательном движении
/// совпадает с v·dt.
pub fn speculative_motion(a: &Body, b: &Body, dt: f32) -> Vec3 {
    let dir = (b.position - a.position).normalize_or_zero();
    let target = dir.cross(a.angular_velocity);
    let r = if target.length_squared() > 1e-12 {
        a.rotation * a.shape.support(a.rotation.inverse() * target)
    } else {
        Vec3::ZERO
    };
    (a.linear_velocity
        + a.angular_velocity
            .cross(r - a.rotation * a.center_of_mass_offset))
        * dt
}

/// Обновить гистерезис CCD-режима (проход шага): включение при сдвиге
/// за шаг выше порога, выключение при скорости ниже выходного. Сдвиг —
/// по самой быстрой точке оболочки (hull_speed: спинящаяся капсула
/// тоннелирует дугой при малых |v| — В2-13).
pub fn update_ccd_state(b: &mut Body, dt: f32) {
    let speed = hull_speed(b);
    if speed * dt > CCD_MOTION_THRESHOLD {
        b.ccd_active = true;
    } else if speed < CCD_EXIT_SPEED {
        b.ccd_active = false;
    }
}

/// Цель покрывается GJK-кастом (все листья — выпуклые формы).
fn castable(shape: &Shape) -> bool {
    match shape {
        Shape::Mesh { .. } => false,
        Shape::Compound { children } => children.iter().all(|c| castable(&c.shape)),
        _ => true,
    }
}

/// Раскрыть compound в список (формa, позиция, поворот) листьев.
fn leaves<'a>(shape: &'a Shape, pos: Vec3, rot: Quat, out: &mut Vec<(&'a Shape, Vec3, Quat)>) {
    match shape {
        Shape::Compound { children } => {
            for c in children {
                leaves(&c.shape, pos + rot * c.translation, rot * c.rotation, out);
            }
        }
        Shape::Mesh { .. } => {}
        _ => out.push((shape, pos, rot)),
    }
}

fn world_support(shape: &Shape, pos: Vec3, rot: Quat) -> impl Fn(Vec3) -> Vec3 + '_ {
    move |d: Vec3| rot * shape.support(rot.inverse() * d) + pos
}

/// Каст формы A (в pa, покоится в начале шага) вдоль motion против
/// формы B (покоится). Консервативное продвижение: шаг = GJK-расстояние
/// (с запасом 0.95 на кривизну боковых касаний).
/// Возвращает (путь до касания вдоль motion, нормаль из A в B, точка на
/// A, точка на B) или None, если за |motion| касания нет.
fn cast_pair(
    sa: &Shape,
    pa: Vec3,
    qa: Quat,
    sb: &Shape,
    pb: Vec3,
    qb: Quat,
    motion: Vec3,
) -> Option<(f32, Vec3, Vec3, Vec3)> {
    let len = motion.length();
    if len < 1e-9 {
        return None;
    }
    let dir = motion / len;
    let mut traveled = 0.0f32;
    for _ in 0..CAST_MAX_ITER {
        let at = pa + dir * traveled;
        let wa = world_support(sa, at, qa);
        let wb = world_support(sb, pb, qb);
        match gjk_closest(&wa, &wb) {
            GjkResult::Intersecting => {
                // Уже в проникновении на этой дистанции: нормаль/точки —
                // из EPA-оценки convex_contact (левый операнд — локальная
                // опора; трансформы convex_contact применяет сам).
                let sup_a = |d: Vec3| sa.support(d);
                let sup_b = |d: Vec3| sb.support(d);
                let (n, ca, cb, _) = convex_contact(&sup_a, &sup_b, at, qa, pb, qb)?;
                return Some((traveled, n, ca, cb));
            }
            GjkResult::Separated {
                point_a,
                point_b,
                distance,
            } => {
                if distance <= TOUCH_EPS {
                    let mut n = (point_b - point_a).normalize_or_zero();
                    if n.length_squared() < 1e-8 {
                        n = Vec3::Y;
                    }
                    return Some((traveled, n, point_a, point_b));
                }
                if traveled + distance >= len {
                    return None; // до цели за шаг не долетит
                }
                traveled += distance * 0.95;
            }
        }
    }
    None
}

/// Спекулятивный manifold пары: каст mover'а (a) вдоль его сдвига шага
/// против цели (b). Точка контакта — первое касание на траектории;
/// проникновение отрицательное: −(путь до касания) — зазор, который
/// солвер разрешает закрыть за шаг. Отдаёт None при промахе.
pub fn speculative_manifold(a: &Body, b: &Body, motion: Vec3) -> Option<ContactManifold> {
    if !castable(&b.shape) {
        return None;
    }
    let mut la = Vec::new();
    leaves(&a.shape, a.position, a.rotation, &mut la);
    let mut lb = Vec::new();
    leaves(&b.shape, b.position, b.rotation, &mut lb);
    let mut best: Option<(f32, Vec3, Vec3, Vec3)> = None;
    for (sa, pa, qa) in &la {
        for (sb, pb, qb) in &lb {
            if let Some(hit) = cast_pair(sa, *pa, *qa, sb, *pb, *qb, motion) {
                if best.is_none_or(|(t, ..)| hit.0 < t) {
                    best = Some(hit);
                }
            }
        }
    }
    let (traveled, n, pa, pb) = best?;
    let mut n = n;
    if n.length_squared() < 1e-8 {
        n = Vec3::Y;
    }
    Some(ContactManifold {
        body_a: a.index,
        body_b: b.index,
        is_sensor: false,
        retained: false,
        points: vec![ContactPoint {
            point1: pa,
            point2: pb,
            normal: n,
            // Отрицательное проникновение = зазор до касания вдоль
            // траектории (солвер: разрешить сближение на зазор − slop).
            penetration: -traveled.max(0.0),
            feature: u16::MAX,
        }],
        friction: 0.5 * (a.friction + b.friction),
        restitution: a.restitution.max(b.restitution),
    })
}

/// Снимок меш-цели для отката (форма — Arc-клон, дёшево).
pub struct MeshRef {
    pub shape: Shape,
    pub pos: Vec3,
    pub rot: Quat,
    pub index: u32,
    pub friction: f32,
}

/// Интеграция позиции быстрого тела с субшаговым откатом против
/// меш-целей: движение делится на шаги ≤ MESH_CLAMP_STEP; после каждого
/// проверяется проникновение в ближайшие меши (broad phase → точный
/// контакт гипотетической позы). При проникновении поза откатывается
/// на субшаг назад, компонент скорости вдоль нормали гасится.
/// Вращение интегрируется однократно вне зависимости от исхода.
pub fn integrate_with_mesh_clamp(body: &mut Body, dt: f32, tree: &BroadTree, meshes: &[MeshRef]) {
    let motion = body.linear_velocity * dt;
    let len = motion.length();
    let k = ((len / MESH_CLAMP_STEP).ceil() as usize).clamp(2, MESH_CLAMP_MAX_SUBSTEPS);
    let sub = motion / k as f32;
    let mut pos = body.position;
    'outer: for _ in 0..k {
        let next = pos + sub;
        let bounds = Body::compute_bounds(&body.shape, next, body.rotation, Vec3::ZERO);
        let mut blocker: Option<Vec3> = None; // нормаль «из тела в меш»
        tree.aabb_traverse(&bounds, |idx| {
            let Some(mesh) = meshes.iter().find(|m| m.index == idx) else {
                return true;
            };
            match collide_pose_with_pose(
                &body.shape,
                next,
                body.rotation,
                body.index,
                body.friction,
                &mesh.shape,
                mesh.pos,
                mesh.rot,
                mesh.index,
                mesh.friction,
            ) {
                Some(m) if !m.points.is_empty() => {
                    blocker = Some(m.points[0].normal);
                    false
                }
                _ => true,
            }
        });
        if let Some(n) = blocker {
            // Откат: не двигаемся дальше, гасим сближение по нормали
            // «из тела в меш» (сближение ⇔ vn > 0).
            let vn = body.linear_velocity.dot(n);
            if vn > 0.0 {
                body.linear_velocity -= n * vn;
            }
            break 'outer;
        }
        pos = next;
    }
    let com = pos + body.rotation * body.center_of_mass_offset;
    body.rotation = crate::math::integrate_rotation(body.rotation, body.angular_velocity, dt);
    body.position = com - body.rotation * body.center_of_mass_offset;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::body::{BodySettings, MotionType};

    fn test_body(shape: Shape, pos: Vec3, motion_type: MotionType) -> Body {
        Body::new(BodySettings {
            position: pos,
            rotation: Quat::IDENTITY,
            shape,
            motion_type,
            friction: 0.2,
            restitution: 0.0,
            mass_override: Some(1.0),
            user_id: 0,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        })
    }

    #[test]
    fn cast_hits_wall_on_path() {
        // Мувер 1×1×1 на x=0 летит +X в стену 0.2 толщиной (центр x=0.7).
        let mover = test_body(
            Shape::Box {
                half: Vec3::splat(0.5),
            },
            Vec3::ZERO,
            MotionType::Dynamic,
        );
        let wall = test_body(
            Shape::Box {
                half: Vec3::new(0.1, 1.0, 1.0),
            },
            Vec3::new(0.7, 0.0, 0.0),
            MotionType::Static,
        );
        // Сдвиг 0.5: без CCD пролетел бы (стена на пути, конечная позиция
        // x=0.5 — ещё до стены); сдвиг 1.0 — гарантированный тоннель.
        let m = speculative_manifold(&mover, &wall, Vec3::new(1.0, 0.0, 0.0))
            .expect("каст находит стену на пути");
        // Путь до касания: лицо мувера x=0.5 до грани стены x=0.6 → 0.1.
        assert!(
            (m.points[0].penetration - (-0.1)).abs() < 0.05,
            "зазор до касания ≈ 0.1: {}",
            m.points[0].penetration
        );
        assert!(
            m.points[0].normal.x > 0.9,
            "нормаль из мувера в стену: {:?}",
            m.points[0].normal
        );
    }

    #[test]
    fn cast_misses_when_short() {
        let mover = test_body(
            Shape::Box {
                half: Vec3::splat(0.5),
            },
            Vec3::ZERO,
            MotionType::Dynamic,
        );
        let wall = test_body(
            Shape::Box {
                half: Vec3::new(0.1, 1.0, 1.0),
            },
            Vec3::new(5.0, 0.0, 0.0),
            MotionType::Static,
        );
        assert!(
            speculative_manifold(&mover, &wall, Vec3::new(1.0, 0.0, 0.0)).is_none(),
            "короткий сдвиг мимо — промах"
        );
    }

    #[test]
    #[ignore]
    fn debug_cast_sphere_box() {
        let sphere = Shape::Sphere { radius: 0.05 };
        let wall = Shape::Box {
            half: Vec3::new(0.1, 2.0, 2.0),
        };
        let hit = cast_pair(
            &sphere,
            Vec3::new(-2.0, 0.0, 0.0),
            Quat::IDENTITY,
            &wall,
            Vec3::ZERO,
            Quat::IDENTITY,
            Vec3::new(0.83, 0.0, 0.0),
        );
        println!("hit={hit:?}");
    }

    #[test]
    fn mesh_target_rejected() {
        let mover = test_body(
            Shape::Box {
                half: Vec3::splat(0.5),
            },
            Vec3::ZERO,
            MotionType::Dynamic,
        );
        let mesh = test_body(
            Shape::Mesh {
                mesh: std::sync::Arc::new(crate::mesh::TriMesh::new(Vec::new(), Vec::new())),
            },
            Vec3::new(0.7, 0.0, 0.0),
            MotionType::Static,
        );
        assert!(speculative_manifold(&mover, &mesh, Vec3::X).is_none());
    }
}
