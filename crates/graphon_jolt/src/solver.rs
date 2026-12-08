//! Солвер: подготовка контактов (плечи, касательные, эффективные
//! массы, warm starting, цели отдачи) и позиционный проход
//! (псевдо-импульсы, как «position solve» Jolt).
//!
//! Проход по скоростям живёт в world.rs (solve_contact_channels /
//! solve_joint_channels) — там нужен раздельный мутабельный доступ к
//! парам тел, удобнее через индексный split. Здесь — данные и позиции.
//!
//! Контакт: непроникновение по нормали (λ ≥ 0, целевая скорость
//! отдачи — restitution), трение — два касательных канала с клампом
//! |λ_t| ≤ μ·λ_n. Без Баумгарте по скоростям: глубину добирает
//! позиционный проход (slop 5 мм, релаксация 0.8).

use glam::{Quat, Vec3};

use crate::body::{Body, MotionType};
use crate::narrow::ContactManifold;
use crate::world::query::tangent_axes;

/// Число итераций по скоростям (проход в world.rs).
pub const VELOCITY_ITERATIONS: usize = 10;
/// Число позиционных итераций.
pub const POSITION_ITERATIONS: usize = 4;
/// Допуск проникновения (м): глубже не исправляем — лежит в slop.
pub const SLOP: f32 = 0.005;
/// Порог скорости отдачи (м/с): медленные касания не отскакивают.
pub const RESTITUTION_THRESHOLD: f32 = 1.0;
/// Релаксация позиционной коррекции (< 1 — без перелёта).
const POSITION_BETA: f32 = 0.8;
/// Кламп глубины позиционной коррекции за шаг (м): удар одной точкой
/// раскручивает тело, геометрия кренится — без клампа stale-глубина
/// следующего кадра превращается в «пинок» и система разгоняется.
/// 0.08: пробой быстрой точкой оболочки за шаг (ω·ρ·dt ~ 0.04–0.05 м
/// при спине) выправляется за один шаг, не накапливаясь в провал
/// (В2-13: капсульная пирамида). Внутри шага от повторного применения
/// страхует pos_applied-накопитель.
const POSITION_MAX_CORRECTION: f32 = 0.08;

/// Вид джойнта.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum JointKind {
    /// Жёсткая связь: 3 линейных + 3 угловых уравнения.
    Fixed,
    /// Точка: 3 линейных.
    Spherical,
    /// Шарнир: 3 линейных + 2 угловых (вращение вокруг оси свободно).
    Revolute,
    /// Призматический (В2-14): скольжение вдоль `axis_a` свободно,
    /// поперёк — 2 линейных, вращение — 3 угловых (как fixed); ход
    /// ограничен `limits` (метры вдоль оси, неравенство).
    Slider,
    /// Дистанционный (В2-14): расстояние между якорями держится в
    /// [min, max] (limits, метры); при limits == None — фиксировано в
    /// `d0` (дистанция на момент создания). Всё остальное свободно.
    Distance,
    /// Swing-twist (как SwingTwistConstraint Jolt): сферический шарнир
    /// с конусом отклонения от покоя (`swing_limit`) и диапазоном
    /// скручивания вокруг оси кости (`limits`, рад). Линейных канала
    /// 3 (якоря); twist/swing-неравенства решаются отдельным блоком
    /// solve_joint_channels (акк. acc[3]/acc[4]) — как twist Revolute.
    /// Нулевой угол — q0 на момент создания.
    SwingTwist,
}

/// Мотор шарнирного джойнта (В2-6): привод вокруг оси Revolute.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct JointMotor {
    /// Целевая угловая скорость вокруг оси (рад/с).
    pub target_velocity: f32,
    /// Целевой угол шарнира (рад; None — чисто скоростной режим).
    pub target_position: Option<f32>,
    /// Агрессия подхода к целевому углу (1/с); 0 — без позиционной части.
    pub position_gain: f32,
    /// Максимальный момент (Н·м): кламп накопленного за шаг импульса —
    /// motor_acc ∈ [−max_torque·dt, +max_torque·dt].
    pub max_torque: f32,
}

/// Угловая пружина-амортизатор (В2-6): мягко тянет относительную
/// ориентацию джойнта к его q0. Для Spherical (мягкая шаровая связка)
/// и Fixed (упругая жёсткая связь) — то, что нужно ragdoll (В2-7).
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct JointSpring {
    /// Собственная частота (Гц): жёсткость k = (2π·frequency)²·I_red.
    pub frequency: f32,
    /// Демпфирование: 1 — критическое (возврат без колебаний),
    /// < 1 — колебательный, > 1 — вязкий.
    pub damping: f32,
    /// Кламп момента (Н·м); ≤ 0 — без клампа.
    pub max_torque: f32,
}

/// Джойнт между телами (якоря/ось — в локалях тел).
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct JointData {
    pub body_a: u32,
    pub body_b: u32,
    pub kind: JointKind,
    pub anchor_a: Vec3,
    pub anchor_b: Vec3,
    /// Ось шарнира в локале тела A (Revolute/Slider; у Slider — ось
    /// скольжения).
    pub axis_a: Vec3,
    /// Угловые лимиты в радианах (Revolute) или ход в метрах (Slider,
    /// Distance: [min, max] расстояния; None — фиксировано в d0) — В2-14.
    /// У SwingTwist — диапазон скручивания вокруг `axis_a`.
    pub limits: Option<(f32, f32)>,
    /// Максимальный угол отклонения от покоя (рад, конус) — SwingTwist;
    /// None — свободное отклонение. Не используется прочими видами.
    pub swing_limit: Option<f32>,
    /// Относительная ориентация q_a⁻¹⊗q_b в момент создания (ноль
    /// угла шарнира — отсюда; для Slider нулевая ориентация держится
    /// 3 угловыми каналами).
    pub q0: Quat,
    /// Дистанция между якорями в момент создания (Distance, В2-14;
    /// для остальных 0). Не редактируется: цель дистанционного канала.
    pub d0: f32,
    /// Накопленные импульсы (warm starting): 3 линейных + 3 угловых.
    pub acc: [f32; 6],
    /// Мотор вокруг оси (только Revolute; В2-6). Пока задан — остров
    /// не засыпает (привод держит бодрствование, как у Jolt). Мотор и
    /// лимиты делят twist-накопитель acc[5]: при заданном моторе лимиты
    /// не применяются (привод важнее упора).
    pub motor: Option<JointMotor>,
    /// Угловая пружина к q0 (Spherical; В2-6). Для Fixed бессмысленна —
    /// его жёсткие угловые каналы всё равно запирают вращение; мягкая
    /// связка — это Spherical + пружина.
    pub spring: Option<JointSpring>,
    /// Накопленный импульс пружины (отдельно от acc каналов: у Fixed
    /// acc[5] занят жёстким угловым каналом). Обнуляется каждый шаг —
    /// импульс пружины не персистентен (иначе warm start двоил бы его).
    pub spring_acc: f32,
    /// Накопленный импульс мотора за шаг. Обнуляется каждый шаг: у
    /// целевой-скоростного привода импульс равновесия ~0, накопление
    /// между шагами даёт положительную обратную связь (разгон до
    /// бесконечности). Кламп ±max_torque·dt — БЮДЖЕТ ШАГА, а не итерации.
    pub motor_acc: f32,
}

/// Точка контакта в рабочем виде солвера.
#[derive(Clone)]
pub struct ContactConstraintPoint {
    /// Мидпоинт контакта (мир).
    pub position: Vec3,
    pub r_a: Vec3,
    pub r_b: Vec3,
    pub normal: Vec3,
    pub penetration: f32,
    /// Касательная ось трения t1 (вторая — n×t1).
    pub t1: Vec3,
    pub k_n: f32,
    pub k_t1: f32,
    pub k_t2: f32,
    /// Накопленные импульсы (warm starting).
    pub acc_n: f32,
    pub acc_t1: f32,
    pub acc_t2: f32,
    /// Целевая скорость отдачи (restitution), ≥ 0.
    pub restitution_target: f32,
    /// Суммарная позиционная поправка за шаг (кламп: глубина stale —
    /// без неё итерации NGS накладываются и тело «взлетает»).
    pub pos_applied: f32,
    pub feature: u16,
}

/// Контактное ограничение пары тел (manifold → точки).
#[derive(Clone)]
pub struct ContactConstraint {
    pub body_a: u32,
    pub body_b: u32,
    pub friction: f32,
    pub restitution: f32,
    pub points: Vec<ContactConstraintPoint>,
    /// Retained-ограничение (В2-13): восстановлено из кэша, глубина 0 —
    /// гасит сближение без warm start (накопленный импульс не возвращаем:
    /// «зомби» взрывал рэгдоллы с моторами).
    pub retained: bool,
}

/// Кэшированная точка контакта для warm starting (ключ — пара тел,
/// матчинг точек: точный feature-id, иначе по близости позиции и
/// согласию нормали — В2-5). Цель отдачи не кэшируется: считается
/// свежей каждый шаг (иначе «вечный отскок» от протухшего target на
/// сохранённом контакте).
#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct CachedContactPoint {
    pub position: Vec3,
    pub normal: Vec3,
    pub acc_n: f32,
    pub acc_t1: f32,
    pub acc_t2: f32,
    /// Признак точки (бокс-бокс ставит стабильные id) — матчинг
    /// feature-first, близость — фолбэк.
    pub feature: u16,
    /// Контактная персистентность (В2-13): сколько шагов точка живёт
    /// без подтверждения narrow phase (источник retained-манифолдов).
    /// 0 — свежая из narrow phase этого шага.
    pub age: u8,
    /// Глубина на момент записи (для retained-восстановления; у точек
    /// без подтверждения обнуляется при старении — иначе «вечная
    /// глубина» держала бы тела приподнятыми).
    pub penetration: f32,
}

/// Эффективная масса канала направления n для точки с плечами r_a/r_b.
pub fn effective_mass(
    n: Vec3,
    r_a: Vec3,
    r_b: Vec3,
    inv_ma: f32,
    inv_mb: f32,
    inv_i_a: &glam::Mat3,
    inv_i_b: &glam::Mat3,
) -> f32 {
    let ra_x_n = r_a.cross(n);
    let rb_x_n = r_b.cross(n);
    inv_ma + inv_mb + ra_x_n.dot(*inv_i_a * ra_x_n) + rb_x_n.dot(*inv_i_b * rb_x_n)
}

/// Подготовить контактные ограничения из manifold'ов: плечи, касательная,
/// эффективные массы, warm starting из кэша и цели отдачи для новых точек
/// (от скорости сближения после интеграции гравитации, до решения).
/// Спекулятивные точки (CCD, penetration < 0): цель — разрешить
/// сближение ровно на (−penetration − slop) за шаг (dt): тело долетает
/// до стены и встаёт, не пролетая сквозь.
pub fn prepare_contacts(
    manifolds: &[ContactManifold],
    bodies: &[Body],
    cache: &std::collections::HashMap<(u32, u32), Vec<CachedContactPoint>>,
    dt: f32,
) -> Vec<ContactConstraint> {
    let mut out = Vec::with_capacity(manifolds.len());
    for m in manifolds {
        // Сенсор: контакты только для событий — ограничение пустое,
        // солвер ничего не решает (индексация 1:1 с manifold'ами для
        // событий Started сохраняется).
        if m.is_sensor {
            out.push(ContactConstraint {
                body_a: m.body_a,
                body_b: m.body_b,
                friction: m.friction,
                restitution: m.restitution,
                points: Vec::new(),
                retained: false,
            });
            continue;
        }
        let a = &bodies[m.body_a as usize];
        let b = &bodies[m.body_b as usize];
        let inv_ma = if a.motion_type.is_dynamic() {
            a.inverse_mass
        } else {
            0.0
        };
        let inv_mb = if b.motion_type.is_dynamic() {
            b.inverse_mass
        } else {
            0.0
        };
        let inv_i_a = a.inverse_inertia_world;
        let inv_i_b = b.inverse_inertia_world;
        let cached = cache.get(&(m.body_a, m.body_b));
        let mut points = Vec::with_capacity(m.points.len());
        for p in m.points.iter() {
            let mid = (p.point1 + p.point2) * 0.5;
            let r_a = mid - a.center_of_mass_world();
            let r_b = mid - b.center_of_mass_world();
            let n = p.normal.normalize_or_zero();
            let up = if n.abs().y < 0.9 { Vec3::Y } else { Vec3::X };
            let t1 = n.cross(up).normalize_or_zero();
            let k_n = effective_mass(n, r_a, r_b, inv_ma, inv_mb, &inv_i_a, &inv_i_b);
            let k_t1 = effective_mass(t1, r_a, r_b, inv_ma, inv_mb, &inv_i_a, &inv_i_b);
            let t2 = n.cross(t1).normalize_or_zero();
            let k_t2 = effective_mass(t2, r_a, r_b, inv_ma, inv_mb, &inv_i_a, &inv_i_b);

            let mut acc_n = 0.0;
            let mut acc_t1 = 0.0;
            let mut acc_t2 = 0.0;
            // Retained-точки (В2-13) не матчим с кэшем: накопленный
            // импульс «зомби» возвращался бы на плечах устаревшей точки
            // (взрыв ragdoll-цепей с моторами).
            if !m.retained {
                if let Some(cached_points) = cached {
                    // Матчинг: точный feature-id (оба ненулевые и равные) —
                    // иначе по близости (В2-5).
                    let by_feature =
                        p.feature != 0 && cached_points.iter().any(|c| c.feature == p.feature);
                    for c in cached_points {
                        let matched = if by_feature {
                            c.feature == p.feature
                        } else {
                            (c.position - mid).length_squared() < 0.02 * 0.02
                                && c.normal.dot(n) > 0.99
                        };
                        if matched {
                            acc_n = c.acc_n;
                            acc_t1 = c.acc_t1;
                            acc_t2 = c.acc_t2;
                            break;
                        }
                    }
                }
            }
            // Цель отдачи — свежая, от текущей скорости сближения
            // (после интеграции гравитации, до решения). Конвенция
            // нормали «из A в B»: сближение ⇔ vn > 0; после отскока
            // vn должна стать −restitution·vn. Спекулятивные точки
            // (CCD): отдачи нет — кламп сближения на зазор шага.
            let restitution_target = if p.penetration < 0.0 {
                let gap = -p.penetration;
                ((gap - SLOP).max(0.0) / dt).min(1e6)
            } else {
                let v_rel = (a.linear_velocity + a.angular_velocity.cross(r_a))
                    - (b.linear_velocity + b.angular_velocity.cross(r_b));
                let vn = v_rel.dot(n);
                if vn > RESTITUTION_THRESHOLD && m.restitution > 0.0 {
                    -m.restitution * vn
                } else {
                    0.0
                }
            };
            points.push(ContactConstraintPoint {
                position: mid,
                r_a,
                r_b,
                normal: n,
                penetration: p.penetration,
                t1,
                k_n: k_n.max(1e-6),
                k_t1: k_t1.max(1e-6),
                k_t2: k_t2.max(1e-6),
                acc_n,
                acc_t1,
                acc_t2,
                restitution_target,
                pos_applied: 0.0,
                feature: p.feature,
            });
        }
        out.push(ContactConstraint {
            body_a: m.body_a,
            body_b: m.body_b,
            friction: m.friction,
            restitution: m.restitution,
            points,
            retained: m.retained,
        });
    }
    out
}

// ─── Позиционный проход ────────────────────────────────────────────────

/// Позиционная коррекция контактов (прямое смещение поз — как
/// «position solve» Jolt; псевдо-скорости не заводим). Глубина в
/// manifold'е stale (снята до интеграции): поправку накапливаем в
/// pos_applied и клампим суммой — иначе 4 итерации × β применяют
/// поправку 4 раза и тело «взлетает».
pub fn solve_position_contacts(bodies: &mut [Body], c: &mut ContactConstraint) {
    for pi in 0..c.points.len() {
        let err_total = (c.points[pi].penetration - SLOP).min(POSITION_MAX_CORRECTION);
        let remaining = err_total - c.points[pi].pos_applied;
        if remaining <= 0.0 {
            continue;
        }
        let (p_normal, p_ra, p_rb) = {
            let p = &c.points[pi];
            (p.normal, p.r_a, p.r_b)
        };
        let (a, b) = two_bodies(bodies, c.body_a, c.body_b);
        let inv_ma = if a.motion_type.is_dynamic() {
            a.inverse_mass
        } else {
            0.0
        };
        let inv_mb = if b.motion_type.is_dynamic() {
            b.inverse_mass
        } else {
            0.0
        };
        if inv_ma + inv_mb == 0.0 {
            continue;
        }
        let k = effective_mass(
            p_normal,
            p_ra,
            p_rb,
            inv_ma,
            inv_mb,
            &a.inverse_inertia_world,
            &b.inverse_inertia_world,
        )
        .max(1e-6);
        // Поправка ровно на remaining (β<1 — без перелёта), накопление
        // защищает от повторного применения stale-глубины.
        let lam = POSITION_BETA * remaining / k;
        correct_position(a, -p_normal * lam, p_ra);
        correct_position(b, p_normal * lam, p_rb);
        c.points[pi].pos_applied += lam * k;
    }
}

/// Сместить позу тела на «позиционный импульс» (позиция + угол).
fn correct_position(body: &mut Body, lin: Vec3, r: Vec3) {
    if body.motion_type != MotionType::Dynamic {
        return;
    }
    // Positional corrections translate the COM; shape origin follows the
    // rotated local COM offset, so resolving collision does not create drift.
    let com = body.center_of_mass_world() + lin * body.inverse_mass;
    let domega = body.inverse_inertia_world * r.cross(lin);
    body.rotation = (Quat::from_xyzw(domega.x, domega.y, domega.z, 0.0) * body.rotation
        + body.rotation)
        .normalize();
    body.position = com - body.rotation * body.center_of_mass_offset;
}

/// Разложение относительной ротации `q_delta` (в локале тела A) на
/// twist (скручивание вокруг `axis_local`) и swing (отклонение, ось ⊥
/// `axis_local`) — конвенция Jolt GetSwingTwist: q = swing·twist.
/// Возвращает (θ_twist ∈ (−π, π], θ_swing ∈ [0, π], ось swing в локале A).
pub(crate) fn swing_twist_decompose(q_delta: Quat, axis_local: Vec3) -> (f32, f32, Vec3) {
    // Кратчайшее вращение: знак кватерниона двузначен, фиксируем w ≥ 0.
    let q = if q_delta.w < 0.0 {
        Quat::from_xyzw(-q_delta.x, -q_delta.y, -q_delta.z, -q_delta.w)
    } else {
        q_delta
    };
    let v = Vec3::new(q.x, q.y, q.z);
    let theta_t = 2.0 * axis_local.dot(v).atan2(q.w);
    let q_twist = Quat::from_axis_angle(axis_local, theta_t);
    let q_swing = (q * q_twist.inverse()).normalize();
    let sv = Vec3::new(q_swing.x, q_swing.y, q_swing.z);
    let s_len = sv.length();
    let theta_s = 2.0 * s_len.atan2(q_swing.w);
    let axis_s = if s_len > 1e-6 { sv / s_len } else { Vec3::X };
    (theta_t, theta_s, axis_s)
}

/// Позиционная коррекция джойнтов. Fixed/Spherical/Revolute —
/// совпадение якорей по 3 осям (+ ориентация для fixed). Revolute и
/// SwingTwist дополнительно клампят угловые лимиты позиционно: чисто
/// velocity-неравенство против постоянного момента даёт равновесие с
/// большим сбоем (см. solve_position_revolute_limit). Slider —
/// совпадение якорей ПОПЕРЁК оси скольжения + ориентация как fixed +
/// кламп хода. Distance — только расстояние между якорями в
/// [min, max]/d0.
pub fn solve_position_joints(bodies: &mut [Body], joints: &[&JointData]) {
    for j in joints {
        let (r_a, r_b) = {
            let a = &bodies[j.body_a as usize];
            let b = &bodies[j.body_b as usize];
            (a.rotation * j.anchor_a, b.rotation * j.anchor_b)
        };
        let err = {
            let (a, b) = two_bodies(bodies, j.body_a, j.body_b);
            (b.position + r_b) - (a.position + r_a)
        };
        let (inv_ma, inv_mb) = {
            let (a, b) = two_bodies(bodies, j.body_a, j.body_b);
            (
                if a.motion_type.is_dynamic() {
                    a.inverse_mass
                } else {
                    0.0
                },
                if b.motion_type.is_dynamic() {
                    b.inverse_mass
                } else {
                    0.0
                },
            )
        };
        if inv_ma + inv_mb == 0.0 {
            continue;
        }
        match j.kind {
            JointKind::Distance => {
                let d = err.length();
                if d < 1e-9 {
                    continue;
                }
                let (min, max) = j.limits.unwrap_or((j.d0, j.d0));
                let target = d.clamp(min, max);
                let e = d - target;
                if e.abs() < 1e-9 {
                    continue;
                }
                let n = err / d;
                let (a, b) = two_bodies(bodies, j.body_a, j.body_b);
                let kk = effective_mass(
                    n,
                    r_a,
                    r_b,
                    inv_ma,
                    inv_mb,
                    &a.inverse_inertia_world,
                    &b.inverse_inertia_world,
                )
                .max(1e-6);
                let lam = POSITION_BETA * e / kk;
                correct_position(a, n * lam, r_a);
                correct_position(b, -n * lam, r_b);
            }
            JointKind::Slider => {
                let axis = {
                    let a = &bodies[j.body_a as usize];
                    (a.rotation * j.axis_a).normalize_or_zero()
                };
                // Поперёк оси: 2 канала (достаточно пары независимых
                // направлений из tangent_axes; ось исключена).
                let (u, v) = tangent_axes(axis);
                for dir in [u, v] {
                    let e = err.dot(dir);
                    if e.abs() < 1e-9 {
                        continue;
                    }
                    let (a, b) = two_bodies(bodies, j.body_a, j.body_b);
                    let kk = effective_mass(
                        dir,
                        r_a,
                        r_b,
                        inv_ma,
                        inv_mb,
                        &a.inverse_inertia_world,
                        &b.inverse_inertia_world,
                    )
                    .max(1e-6);
                    let lam = POSITION_BETA * e / kk;
                    correct_position(a, dir * lam, r_a);
                    correct_position(b, -dir * lam, r_b);
                }
                // Ход: кламп проекции на ось в limits (метры).
                if let Some((min, max)) = j.limits {
                    let x = err.dot(axis);
                    let e = x - x.clamp(min, max);
                    if e.abs() > 1e-9 {
                        let (a, b) = two_bodies(bodies, j.body_a, j.body_b);
                        let kk = effective_mass(
                            axis,
                            r_a,
                            r_b,
                            inv_ma,
                            inv_mb,
                            &a.inverse_inertia_world,
                            &b.inverse_inertia_world,
                        )
                        .max(1e-6);
                        let lam = POSITION_BETA * e / kk;
                        correct_position(a, axis * lam, r_a);
                        correct_position(b, -axis * lam, r_b);
                    }
                }
                solve_position_orientation(bodies, j, inv_ma, inv_mb);
            }
            _ => {
                for k in 0..3 {
                    let dir = Vec3::new(
                        if k == 0 { 1.0 } else { 0.0 },
                        if k == 1 { 1.0 } else { 0.0 },
                        if k == 2 { 1.0 } else { 0.0 },
                    );
                    let (a, b) = two_bodies(bodies, j.body_a, j.body_b);
                    let kk = effective_mass(
                        dir,
                        r_a,
                        r_b,
                        inv_ma,
                        inv_mb,
                        &a.inverse_inertia_world,
                        &b.inverse_inertia_world,
                    )
                    .max(1e-6);
                    // err = wb − wa: уменьшаем, сдигая b ПРОТИВ err, a — вдоль
                    // (инверсия знака против velocity-канала: там cdot = va − vb).
                    let lam = POSITION_BETA * err[k] / kk;
                    correct_position(a, dir * lam, r_a);
                    correct_position(b, -dir * lam, r_b);
                }
                if j.kind == JointKind::Fixed {
                    solve_position_orientation(bodies, j, inv_ma, inv_mb);
                }
                if j.kind == JointKind::Revolute {
                    solve_position_revolute_limit(bodies, j);
                }
                if j.kind == JointKind::SwingTwist {
                    solve_position_swing_twist(bodies, j);
                }
            }
        }
    }
}

/// Позиционный кламп twist-лимита Revolute: без него лимит — чисто
/// velocity-неравенство с bias·rate, и против постоянного момента
/// (гравитация) выходит равновесие с большим статическим сбоем (маятник
/// «держится» на −0.55 рад при лимите −0.3 — репр debug_revolute_limit).
/// Та же односторонняя коррекция, что у swing-twist.
fn solve_position_revolute_limit(bodies: &mut [Body], j: &JointData) {
    let Some((min, max)) = j.limits else {
        return;
    };
    let (axis_w, theta) = {
        let (a, b) = two_bodies(bodies, j.body_a, j.body_b);
        let q_delta = (a.rotation.inverse() * b.rotation) * j.q0.inverse();
        let (theta, _, _) = swing_twist_decompose(q_delta, j.axis_a);
        (a.rotation * j.axis_a, theta)
    };
    let e = theta - theta.clamp(min, max);
    if e.abs() > 1e-6 {
        clamp_rotation_about(bodies, j, axis_w, e);
    }
}

/// Позиционный кламп SwingTwist: twist — вращение обоих тел вокруг оси
/// кости, swing — вокруг текущей swing-оси, на долю ошибки за пределами
/// лимита (оба — неравенства, только в сторону возврата). Знаки: b
/// крутим ПРОТИВ ошибки (уменьшает угол отклонения), a — по ошибке.
fn solve_position_swing_twist(bodies: &mut [Body], j: &JointData) {
    let (axis_w, s_axis_w, theta_t, theta_s) = {
        let (a, b) = two_bodies(bodies, j.body_a, j.body_b);
        let q_delta = (a.rotation.inverse() * b.rotation) * j.q0.inverse();
        let (theta_t, theta_s, axis_s) = swing_twist_decompose(q_delta, j.axis_a);
        (a.rotation * j.axis_a, a.rotation * axis_s, theta_t, theta_s)
    };
    if let Some((min, max)) = j.limits {
        let e = theta_t - theta_t.clamp(min, max);
        if e.abs() > 1e-6 {
            clamp_rotation_about(bodies, j, axis_w, e);
        }
    }
    if let Some(smax) = j.swing_limit {
        let e = theta_s - smax;
        if e > 1e-6 {
            clamp_rotation_about(bodies, j, s_axis_w, e);
        }
    }
}

/// Повернуть тела a/b вокруг `axis_w` на доли ошибки `e` (по инерционным
/// долям, как solve_position_orientation): a — по ошибке, b — против.
fn clamp_rotation_about(bodies: &mut [Body], j: &JointData, axis_w: Vec3, e: f32) {
    let (inv_ia, inv_ib) = {
        let (a, b) = two_bodies(bodies, j.body_a, j.body_b);
        (
            a.local_inverse_inertia.length(),
            b.local_inverse_inertia.length(),
        )
    };
    let sum = inv_ia + inv_ib;
    if sum < 1e-6 {
        return;
    }
    let (a, b) = two_bodies(bodies, j.body_a, j.body_b);
    correct_rotation(a, axis_w * (e * POSITION_BETA * (inv_ia / sum)));
    correct_rotation(b, axis_w * (-e * POSITION_BETA * (inv_ib / sum)));
}

/// Позиционная угловая коррекция: b докручиваем к q_target = a·q0 (знак
/// +), a — против. Общая часть Fixed и Slider (В2-14).
fn solve_position_orientation(bodies: &mut [Body], j: &JointData, _inv_ma: f32, _inv_mb: f32) {
    let q_err = {
        let (a, b) = two_bodies(bodies, j.body_a, j.body_b);
        (a.rotation * j.q0) * b.rotation.inverse()
    };
    let e = Vec3::new(q_err.x, q_err.y, q_err.z) * 2.0; // малый угол
    let (inv_ia, inv_ib) = {
        let (a, b) = two_bodies(bodies, j.body_a, j.body_b);
        (
            a.local_inverse_inertia.length(),
            b.local_inverse_inertia.length(),
        )
    };
    let sum = inv_ia + inv_ib;
    if sum > 1e-6 {
        let wa = inv_ia / sum;
        let wb = inv_ib / sum;
        let (a, b) = two_bodies(bodies, j.body_a, j.body_b);
        correct_rotation(a, e * (-POSITION_BETA * wa));
        correct_rotation(b, e * (POSITION_BETA * wb));
    }
}

/// Повернуть тело на малый угол (вектор = направление × величина).
fn correct_rotation(body: &mut Body, e: Vec3) {
    if body.motion_type != MotionType::Dynamic {
        return;
    }
    let angle = e.length();
    if angle < 1e-9 {
        return;
    }
    let dq = Quat::from_axis_angle(e / angle, angle);
    body.rotation = (dq * body.rotation).normalize();
}

/// Пара тел из слайса (a ≠ b).
fn two_bodies(bodies: &mut [Body], a: u32, b: u32) -> (&mut Body, &mut Body) {
    debug_assert_ne!(a, b);
    let (a, b) = (a as usize, b as usize);
    if a < b {
        let (l, r) = bodies.split_at_mut(b);
        (&mut l[a], &mut r[0])
    } else {
        let (l, r) = bodies.split_at_mut(a);
        (&mut r[0], &mut l[b])
    }
}
