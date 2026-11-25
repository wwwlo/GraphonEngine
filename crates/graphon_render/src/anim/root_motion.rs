//! Root-motion и прочие хелперы: контакты, layer_coverage, скорости джойнтов (этап R5: механический вынос из anim.rs без изменения логики).
use super::*;

/// Окно контакта FeetLock: обычный случай t ≤ time ≤ t_end; окно,
/// переходящее через конец лупа (t_end < t) — time ≥ t или time ≤ t_end.
pub(crate) fn in_contact_window(t: f32, t_end: f32, time: f32) -> bool {
    if t <= t_end {
        time >= t && time <= t_end
    } else {
        time >= t || time <= t_end
    }
}

/// Транляция корня (джойнт 0) клипа в момент t (кламп за края). Нет
/// канала — ноль (флаг root_motion на таком клипе бессмыслен, но безвреден).
pub(crate) fn root_translation_at(clip: &Clip, t: f32) -> Vec3 {
    let time = t.clamp(0.0, clip.duration);
    clip.channels
        .iter()
        .find(|ch| ch.joint == 0 && ch.target == ChannelTarget::Translation)
        .and_then(|ch| match &ch.values {
            ChannelValues::Vec3(v) if !ch.times.is_empty() => {
                Some(sample_vec3(v, &ch.times, time, ch.interp))
            }
            _ => None,
        })
        .unwrap_or(Vec3::ZERO)
}

/// Поворот корня (джойнт 0) клипа в момент t (33c); нет канала — identity.
pub(crate) fn root_rotation_at(clip: &Clip, t: f32) -> Quat {
    let time = t.clamp(0.0, clip.duration);
    clip.channels
        .iter()
        .find(|ch| ch.joint == 0 && ch.target == ChannelTarget::Rotation)
        .and_then(|ch| match &ch.values {
            ChannelValues::Quat(q) if !ch.times.is_empty() => {
                Some(sample_quat(q, &ch.times, time, ch.interp))
            }
            _ => None,
        })
        .unwrap_or(Quat::IDENTITY)
}

pub(crate) fn yaw_of(q: Quat) -> f32 {
    q.to_euler(glam::EulerRot::YXZ).0
}

/// Угол в (−π, π].
pub(crate) fn wrap_pi(a: f32) -> f32 {
    a.sin().atan2(a.cos())
}

/// Джойнты, которые слой реально анимирует: объединение каналов его
/// клипов с ненулевым весом. Не покрытые джойнты слоя проваливаются к
/// нижним.
pub(crate) fn layer_coverage(
    active: &[ActiveClip],
    active_spaces: &[ActiveSpace],
    blend_spaces: &[BlendSpace],
    clips: &[Clip],
    n: usize,
) -> Vec<bool> {
    let mut cov = vec![false; n];
    let mark = |clip: usize, cov: &mut Vec<bool>| {
        if let Some(clip) = clips.get(clip) {
            for ch in &clip.channels {
                let j = ch.joint as usize;
                if j < n {
                    cov[j] = true;
                }
            }
        }
    };
    for a in active.iter().filter(|a| a.weight > 1e-4) {
        mark(a.clip, &mut cov);
    }
    // Сэмплы спейсов (32d) покрывают джойнты своих клипов.
    for s in active_spaces.iter().filter(|s| s.weight > 1e-4) {
        let Some(bs) = blend_spaces.get(s.space) else {
            continue;
        };
        for (i, w) in s.sample_weights.iter().enumerate() {
            if *w > 1e-4 {
                if let Some(sample) = bs.samples.get(i) {
                    mark(sample.clip, &mut cov);
                }
            }
        }
    }
    cov
}

/// nStartBone (51c): срезает маску покрытия до поддерева кости `start` —
/// сама кость и все потомки по parents[]. Вне поддерева слой не пишет.
pub(crate) fn restrict_coverage_to_subtree(cov: &mut [bool], parents: &[i32], start: usize) {
    for (j, slot) in cov.iter_mut().enumerate() {
        let mut p = j;
        loop {
            if p == start {
                break;
            }
            match parents.get(p) {
                Some(par) if *par >= 0 && (*par as usize) != p => p = *par as usize,
                _ => {
                    *slot = false;
                    break;
                }
            }
        }
    }
}

/// Пересекло ли начало окна события (момент `t`) границу кадра
/// (prev, new]: луп — с учётом wrap; событие в t = 0 срабатывает на первом
/// кадре (аналог старта клипа).
pub(crate) fn event_fired(prev: f32, new: f32, t: f32, looping: bool) -> bool {
    if looping && new < prev {
        t > prev || t <= new
    } else {
        let entered = t > prev || (t == prev && prev <= 1e-6);
        entered && t <= new
    }
}

/// Ось·угол кватерниона (51e): кратчайшая дуга; ноль у вырожденных.
pub(crate) fn axis_angle_of(q: Quat) -> Vec3 {
    let mut w = q.w;
    let mut v = Vec3::new(q.x, q.y, q.z);
    if w < 0.0 {
        w = -w;
        v = -v;
    }
    let len = v.length();
    if len < 1e-9 {
        Vec3::ZERO
    } else {
        v * (2.0 * len.atan2(w) / len)
    }
}

/// Кватернион из вектора «ось·угол» (51e).
pub(crate) fn quat_from_scaled_axis(off: Vec3) -> Quat {
    let ang = off.length();
    if ang < 1e-9 {
        Quat::IDENTITY
    } else {
        Quat::from_axis_angle(off / ang, ang)
    }
}

/// Скорости суставов слоя (51e): между прошлой и текущей позой на шаге dt.
pub(crate) fn joint_velocity(
    prev: &[LocalTransform],
    cur: &[LocalTransform],
    dt: f32,
) -> Vec<JointVel> {
    prev.iter()
        .zip(cur)
        .map(|(p, c)| JointVel {
            t: (c.t - p.t) / dt,
            r: axis_angle_of(c.r * p.r.conjugate()) / dt,
            s: (c.s - p.s) / dt,
        })
        .collect()
}

/// Инерциализационная поза сустава (51e): слой держит смещение от позы
/// старта с экспоненциальным затуханием (обыкновенное решение x(t) =
/// target + e·(from − target) + t·e·(v + λ(from − target)), x'(0) = v):
/// в t=0 поза склеена со старой (без рывка), дальше — к целевой. Поворот
/// — в лог-пространстве: смещение δ(t) поверх целевого кватерниона.
pub(crate) fn inertial_local_pose(
    from: LocalTransform,
    v: JointVel,
    target: LocalTransform,
    elapsed: f32,
    e: f32,
    lam: f32,
) -> LocalTransform {
    let kick =
        |f: Vec3, vel: Vec3, tgt: Vec3| tgt + e * (f - tgt) + elapsed * e * (vel + lam * (f - tgt));
    let d0 = axis_angle_of(target.r.conjugate() * from.r);
    let off = e * d0 + elapsed * e * (v.r + lam * d0);
    LocalTransform {
        t: kick(from.t, v.t, target.t),
        r: (target.r * quat_from_scaled_axis(off)).normalize(),
        s: kick(from.s, v.s, target.s),
    }
}

/// Линейная интерполяция TRS (поворот — slerp по кратчайшей дуге).
pub(crate) fn lerp_local(a: LocalTransform, b: LocalTransform, t: f32) -> LocalTransform {
    LocalTransform {
        t: a.t.lerp(b.t, t),
        r: a.r.slerp(b.r, t),
        s: a.s.lerp(b.s, t),
    }
}

/// Аддитивная прибавка слоя: смещение от rest, умноженное на вес слоя
/// (поворот — дельта-кватернион `pose · rest⁻¹`, подтянутый к identity
/// при w < 1, поверх текущего результата).
pub(crate) fn add_local(
    base: LocalTransform,
    rest: LocalTransform,
    pose: LocalTransform,
    w: f32,
) -> LocalTransform {
    let mut out = base;
    out.t += (pose.t - rest.t) * w;
    let safe_rest_s = rest.s.max(Vec3::splat(1e-6));
    let scale_mul = Vec3::ONE.lerp(pose.s / safe_rest_s, w);
    out.s *= scale_mul;
    let delta = Quat::IDENTITY.slerp(pose.r * rest.r.conjugate(), w);
    out.r = (delta * out.r).normalize();
    out
}
