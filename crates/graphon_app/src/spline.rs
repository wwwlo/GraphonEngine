//! Универсальная пространственная spline-система.
//!
//! Данные живут в `scene::SceneSpline` на `GroupNode`; этот модуль
//! содержит чистую геометрию: Linear/Catmull-Rom/Bezier, closed loop,
//! arc-length параметризацию, world-space frame и nearest-point.

use glam::{Mat4, Quat, Vec3};

use crate::scene::{SceneSpline, SplineInterpolation, SplinePoint};

/// Полный сэмпл сплайна в мировых координатах.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SplineSample {
    pub position: Vec3,
    /// Направление движения вдоль кривой.
    pub tangent: Vec3,
    pub right: Vec3,
    pub up: Vec3,
    /// Пройденное расстояние от начала в world units.
    pub distance: f32,
    /// Нормализованный параметр кривой 0..1.
    pub normalized: f32,
    /// Авторский множитель масштаба в точке.
    pub scale: f32,
    /// Авторский roll вокруг tangent, радианы.
    pub roll: f32,
}

/// Результат поиска ближайшей точки.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SplineClosest {
    pub sample: SplineSample,
    pub distance_to_curve: f32,
}

/// Таблица длины, построенная в мировом пространстве. Это важно при
/// неравномерном масштабе spline-node: локальная длина уже неверна.
#[derive(Clone, Debug, Default)]
pub struct ArcLengthTable {
    entries: Vec<ArcEntry>,
    total: f32,
}

#[derive(Clone, Copy, Debug)]
struct ArcEntry {
    u: f32,
    distance: f32,
    tangent: Vec3,
    /// Rotation-minimizing up vector before author roll is applied.
    up: Vec3,
}

impl ArcLengthTable {
    pub fn build(spline: &SceneSpline, world: Mat4) -> Self {
        let segments = segment_count(spline);
        if segments == 0 || !matrix_is_finite(world) || !spline_is_finite(spline) {
            return Self::default();
        }
        let steps = spline.samples_per_segment.clamp(4, 256) as usize;
        let mut entries = Vec::with_capacity(segments * steps + 1);
        let up_hint = world.transform_vector3(Vec3::Y);
        let (start_pos, start_derivative, _, _) = eval_local_segment(spline, 0, 0.0);
        let mut previous = world.transform_point3(start_pos);
        if !previous.is_finite() {
            return Self::default();
        }
        let fallback_forward = world.transform_vector3(Vec3::Z);
        let mut previous_tangent =
            tangent_or_fallback(world.transform_vector3(start_derivative), fallback_forward);
        let (_, mut previous_up) = frame(previous_tangent, up_hint, 0.0);
        entries.push(ArcEntry {
            u: 0.0,
            distance: 0.0,
            tangent: previous_tangent,
            up: previous_up,
        });

        let mut total = 0.0;
        for segment in 0..segments {
            for j in 1..=steps {
                let t = j as f32 / steps as f32;
                let u = (segment as f32 + t) / segments as f32;
                let (local_position, local_derivative, _, _) =
                    eval_local_segment(spline, segment, t);
                let position = world.transform_point3(local_position);
                if !position.is_finite() {
                    return Self::default();
                }
                let delta = position.distance(previous);
                if delta.is_finite() {
                    total += delta;
                }
                let secant = (position - previous).normalize_or_zero();
                let tangent = tangent_or_fallback(
                    world.transform_vector3(local_derivative),
                    if secant.length_squared() > 0.5 {
                        secant
                    } else {
                        previous_tangent
                    },
                );
                let up = transport_up(previous_tangent, tangent, previous_up, up_hint);
                entries.push(ArcEntry {
                    u,
                    distance: total,
                    tangent,
                    up,
                });
                previous = position;
                previous_tangent = tangent;
                previous_up = up;
            }
        }

        if spline.closed && total > 1e-6 && entries.len() > 2 {
            close_frame_loop(&mut entries, total, up_hint);
        }
        Self { entries, total }
    }

    pub fn total_length(&self) -> f32 {
        self.total
    }

    /// Cached normalized sample for editor/debug consumers that need many
    /// frames from the same spline in one pass. The table must have been
    /// built for this spline/world pair.
    pub(crate) fn sample_normalized(
        &self,
        spline: &SceneSpline,
        world: Mat4,
        normalized: f32,
    ) -> Option<SplineSample> {
        if !matrix_is_finite(world) {
            return None;
        }
        let segments = segment_count(spline);
        if segments == 0 {
            return singleton_sample(spline, world);
        }
        if self.entries.is_empty() {
            return None;
        }
        let u = finite_or_zero(normalized).clamp(0.0, 1.0);
        Some(sample_world_u(
            spline,
            world,
            u,
            self.distance_at_u(u),
            self,
        ))
    }

    fn u_at_distance(&self, distance: f32, closed: bool) -> f32 {
        if self.entries.len() < 2 || self.total <= 1e-6 {
            return 0.0;
        }
        let d = if closed {
            distance.rem_euclid(self.total)
        } else {
            distance.clamp(0.0, self.total)
        };
        let idx = self.entries.partition_point(|entry| entry.distance < d);
        if idx == 0 {
            return self.entries[0].u;
        }
        if idx >= self.entries.len() {
            return self.entries.last().map(|e| e.u).unwrap_or(0.0);
        }
        let a = self.entries[idx - 1];
        let b = self.entries[idx];
        let span = b.distance - a.distance;
        let p = if span > 1e-6 {
            (d - a.distance) / span
        } else {
            0.0
        };
        a.u + (b.u - a.u) * p
    }

    fn distance_at_u(&self, u: f32) -> f32 {
        if self.entries.len() < 2 || self.total <= 1e-6 {
            return 0.0;
        }
        let u = u.clamp(0.0, 1.0);
        let idx = self.entries.partition_point(|entry| entry.u < u);
        if idx == 0 {
            return 0.0;
        }
        if idx >= self.entries.len() {
            return self.total;
        }
        let a = self.entries[idx - 1];
        let b = self.entries[idx];
        let span = b.u - a.u;
        let p = if span > 1e-6 { (u - a.u) / span } else { 0.0 };
        a.distance + (b.distance - a.distance) * p
    }

    fn up_at_u(&self, u: f32, tangent: Vec3, up_hint: Vec3) -> Vec3 {
        if self.entries.is_empty() {
            return orthogonal_up(tangent, up_hint, Vec3::Y);
        }
        let u = u.clamp(0.0, 1.0);
        let idx = self.entries.partition_point(|entry| entry.u < u);
        let candidate = if idx == 0 {
            self.entries[0].up
        } else if idx >= self.entries.len() {
            self.entries.last().map(|entry| entry.up).unwrap_or(up_hint)
        } else {
            let a = self.entries[idx - 1];
            let b = self.entries[idx];
            let span = b.u - a.u;
            let p = if span > 1e-6 { (u - a.u) / span } else { 0.0 };
            a.up.lerp(b.up, p)
        };
        orthogonal_up(tangent, candidate, up_hint)
    }
}

/// Дешёвый fingerprint геометрии и world transform для runtime-кэшей.
/// Не является сериализуемым ID: меняется при любом параметре, влияющем
/// на sampling/frame, включая родительский transform.
pub fn revision_key(spline: &SceneSpline, world: Mat4) -> u64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    #[inline]
    fn mix(hash: &mut u64, value: u64) {
        *hash ^= value;
        *hash = hash.wrapping_mul(PRIME);
    }

    let mut hash = OFFSET;
    for value in world.to_cols_array() {
        mix(&mut hash, value.to_bits() as u64);
    }
    mix(
        &mut hash,
        match spline.interpolation {
            SplineInterpolation::Linear => 1,
            SplineInterpolation::CatmullRom => 2,
            SplineInterpolation::Bezier => 3,
        },
    );
    mix(&mut hash, spline.closed as u64);
    mix(&mut hash, spline.samples_per_segment as u64);
    mix(&mut hash, spline.points.len() as u64);
    for point in &spline.points {
        for value in point
            .position
            .into_iter()
            .chain(point.in_handle)
            .chain(point.out_handle)
        {
            mix(&mut hash, value.to_bits() as u64);
        }
        mix(&mut hash, point.roll.to_bits() as u64);
        mix(&mut hash, point.scale.to_bits() as u64);
    }
    // Zero is reserved by BgHost for "revision unavailable / do not cache".
    if hash == 0 {
        1
    } else {
        hash
    }
}

/// Число геометрических сегментов.
pub fn segment_count(spline: &SceneSpline) -> usize {
    match spline.points.len() {
        0 | 1 => 0,
        n if spline.closed => n,
        n => n - 1,
    }
}

/// Описывающая сфера кривой в world space. Использует ту же плотность
/// дискретизации, что arc-length, поэтому учитывает Bezier/Catmull изгибы,
/// а не только контрольные точки.
pub fn world_bounds(spline: &SceneSpline, world: Mat4) -> Option<(Vec3, f32)> {
    if !matrix_is_finite(world) || !spline_is_finite(spline) {
        return None;
    }
    let segments = segment_count(spline);
    if segments == 0 {
        return spline.points.first().and_then(|point| {
            let position = world.transform_point3(Vec3::from_array(point.position));
            position.is_finite().then_some((position, 0.0))
        });
    }
    let steps = spline.samples_per_segment.clamp(4, 256) as usize;
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = Vec3::splat(f32::NEG_INFINITY);
    for segment in 0..segments {
        for j in 0..=steps {
            let t = j as f32 / steps as f32;
            let position = world.transform_point3(eval_local_segment(spline, segment, t).0);
            if position.is_finite() {
                min = min.min(position);
                max = max.max(position);
            }
        }
    }
    if !min.is_finite() || !max.is_finite() {
        return None;
    }
    let center = (min + max) * 0.5;
    let mut radius = 0.0f32;
    for segment in 0..segments {
        for j in 0..=steps {
            let t = j as f32 / steps as f32;
            let position = world.transform_point3(eval_local_segment(spline, segment, t).0);
            if position.is_finite() {
                radius = radius.max(position.distance(center));
            }
        }
    }
    Some((center, radius))
}

/// Длина кривой в world units.
pub fn world_length(spline: &SceneSpline, world: Mat4) -> f32 {
    ArcLengthTable::build(spline, world).total_length()
}

/// Дешёвая позиция по геометрическому параметру 0..1 без построения
/// arc-length table. Предназначена для viewport tessellation/picking, где
/// distance/frame не нужны и таблица на каждый визуальный сэмпл дала бы O(N²).
pub fn world_position_normalized(
    spline: &SceneSpline,
    world: Mat4,
    normalized: f32,
) -> Option<Vec3> {
    if !matrix_is_finite(world) {
        return None;
    }
    let segments = segment_count(spline);
    if segments == 0 {
        return spline.points.first().and_then(|point| {
            let position = world.transform_point3(Vec3::from_array(point.position));
            position.is_finite().then_some(position)
        });
    }
    let normalized = finite_or_zero(normalized);
    let (segment, t) = segment_param(spline, normalized);
    let position = world.transform_point3(eval_local_segment(spline, segment, t).0);
    position.is_finite().then_some(position)
}

/// Сэмпл по нормализованному параметру. Для closed 0 и 1 — одна точка.
pub fn sample_world_normalized(
    spline: &SceneSpline,
    world: Mat4,
    normalized: f32,
) -> Option<SplineSample> {
    if !matrix_is_finite(world) || !spline_is_finite(spline) {
        return None;
    }
    let segments = segment_count(spline);
    if segments == 0 {
        return singleton_sample(spline, world);
    }
    let table = ArcLengthTable::build(spline, world);
    table.sample_normalized(spline, world, normalized)
}

/// Сэмпл по пройденному расстоянию. Closed spline циклический, open —
/// клампится к концам.
pub fn sample_world_distance(
    spline: &SceneSpline,
    world: Mat4,
    distance: f32,
) -> Option<SplineSample> {
    if !matrix_is_finite(world) || !spline_is_finite(spline) {
        return None;
    }
    let segments = segment_count(spline);
    if segments == 0 {
        return singleton_sample(spline, world);
    }
    let distance = finite_or_zero(distance);
    let table = ArcLengthTable::build(spline, world);
    if table.total <= 1e-6 {
        return singleton_sample(spline, world);
    }
    let d = if spline.closed {
        distance.rem_euclid(table.total)
    } else {
        distance.clamp(0.0, table.total)
    };
    let u = table.u_at_distance(d, spline.closed);
    Some(sample_world_u(spline, world, u, d, &table))
}

/// Ближайшая точка к world-space позиции. Сначала используется та же
/// arc-table, затем локально уточняется параметр тернарным поиском.
pub fn closest_world(spline: &SceneSpline, world: Mat4, point: Vec3) -> Option<SplineClosest> {
    if !matrix_is_finite(world) || !spline_is_finite(spline) || !point.is_finite() {
        return None;
    }
    let segments = segment_count(spline);
    if segments == 0 {
        let sample = singleton_sample(spline, world)?;
        return Some(SplineClosest {
            distance_to_curve: sample.position.distance(point),
            sample,
        });
    }
    let table = ArcLengthTable::build(spline, world);
    if table.entries.is_empty() {
        return None;
    }

    let mut best_index = 0usize;
    let mut best_d2 = f32::INFINITY;
    for (i, entry) in table.entries.iter().enumerate() {
        let (segment, t) = segment_param(spline, entry.u);
        let local = eval_local_segment(spline, segment, t).0;
        let p = world.transform_point3(local);
        let d2 = p.distance_squared(point);
        if d2 < best_d2 {
            best_d2 = d2;
            best_index = i;
        }
    }

    let left_index = best_index.saturating_sub(1);
    let right_index = (best_index + 1).min(table.entries.len() - 1);
    let mut lo = table.entries[left_index].u;
    let mut hi = table.entries[right_index].u;
    if (hi - lo).abs() < 1e-7 {
        lo = (table.entries[best_index].u - 1.0 / (segments as f32 * 8.0)).max(0.0);
        hi = (table.entries[best_index].u + 1.0 / (segments as f32 * 8.0)).min(1.0);
    }
    for _ in 0..12 {
        let a = lo + (hi - lo) / 3.0;
        let b = hi - (hi - lo) / 3.0;
        let (sa, ta) = segment_param(spline, a);
        let (sb, tb) = segment_param(spline, b);
        let da = world
            .transform_point3(eval_local_segment(spline, sa, ta).0)
            .distance_squared(point);
        let db = world
            .transform_point3(eval_local_segment(spline, sb, tb).0)
            .distance_squared(point);
        if da <= db {
            hi = b;
        } else {
            lo = a;
        }
    }
    let u = (lo + hi) * 0.5;
    let distance = table.distance_at_u(u);
    let sample = sample_world_u(spline, world, u, distance, &table);
    Some(SplineClosest {
        distance_to_curve: sample.position.distance(point),
        sample,
    })
}

fn finite_or_zero(value: f32) -> f32 {
    if value.is_finite() {
        value
    } else {
        0.0
    }
}

fn matrix_is_finite(matrix: Mat4) -> bool {
    matrix.to_cols_array().into_iter().all(f32::is_finite)
}

fn spline_is_finite(spline: &SceneSpline) -> bool {
    spline.points.iter().all(|point| {
        point.position.into_iter().all(f32::is_finite)
            && point.in_handle.into_iter().all(f32::is_finite)
            && point.out_handle.into_iter().all(f32::is_finite)
            && point.roll.is_finite()
            && point.scale.is_finite()
    })
}

fn singleton_sample(spline: &SceneSpline, world: Mat4) -> Option<SplineSample> {
    let point = spline.points.first()?;
    let position = world.transform_point3(Vec3::from_array(point.position));
    let forward = world.transform_vector3(Vec3::Z).normalize_or_zero();
    let tangent = if forward.length_squared() > 0.5 {
        forward
    } else {
        Vec3::Z
    };
    let (right, up) = frame(tangent, world.transform_vector3(Vec3::Y), point.roll);
    Some(SplineSample {
        position,
        tangent,
        right,
        up,
        distance: 0.0,
        normalized: 0.0,
        scale: point.scale.max(0.0),
        roll: point.roll,
    })
}

fn sample_world_u(
    spline: &SceneSpline,
    world: Mat4,
    u: f32,
    distance: f32,
    table: &ArcLengthTable,
) -> SplineSample {
    let segments = segment_count(spline).max(1);
    let (segment, t) = segment_param(spline, u);
    let (local_pos, local_derivative, roll, scale) = eval_local_segment(spline, segment, t);
    let position = world.transform_point3(local_pos);
    let mut tangent = world
        .transform_vector3(local_derivative)
        .normalize_or_zero();
    if tangent.length_squared() < 0.5 || !tangent.is_finite() {
        // Дегенеративные соседние точки: берём секущую вокруг параметра.
        let eps = 1.0 / (segments as f32 * 1024.0);
        let ua = (u - eps).max(0.0);
        let ub = (u + eps).min(1.0);
        let (sa, ta) = segment_param(spline, ua);
        let (sb, tb) = segment_param(spline, ub);
        let a = world.transform_point3(eval_local_segment(spline, sa, ta).0);
        let b = world.transform_point3(eval_local_segment(spline, sb, tb).0);
        tangent = (b - a).normalize_or_zero();
    }
    if tangent.length_squared() < 0.5 || !tangent.is_finite() {
        tangent = tangent_or_fallback(world.transform_vector3(Vec3::Z), Vec3::Z);
    }
    let up_hint = world.transform_vector3(Vec3::Y);
    let base_up = table.up_at_u(u, tangent, up_hint);
    let (right, up) = frame_from_up(tangent, base_up, up_hint, roll);
    SplineSample {
        position,
        tangent,
        right,
        up,
        distance,
        normalized: u.clamp(0.0, 1.0),
        scale: scale.max(0.0),
        roll,
    }
}

fn tangent_or_fallback(candidate: Vec3, fallback: Vec3) -> Vec3 {
    let tangent = candidate.normalize_or_zero();
    if tangent.is_finite() && tangent.length_squared() > 0.5 {
        tangent
    } else {
        let fallback = fallback.normalize_or_zero();
        if fallback.is_finite() && fallback.length_squared() > 0.5 {
            fallback
        } else {
            Vec3::Z
        }
    }
}

fn orthogonal_up(tangent: Vec3, candidate: Vec3, fallback_hint: Vec3) -> Vec3 {
    let tangent = tangent_or_fallback(tangent, Vec3::Z);
    let projected = candidate - tangent * candidate.dot(tangent);
    let up = projected.normalize_or_zero();
    if up.is_finite() && up.length_squared() > 0.5 {
        return up;
    }
    let mut hint = fallback_hint.normalize_or_zero();
    if !hint.is_finite() || hint.length_squared() < 0.5 || tangent.dot(hint).abs() > 0.98 {
        hint = if tangent.dot(Vec3::Y).abs() < 0.98 {
            Vec3::Y
        } else {
            Vec3::X
        };
    }
    (hint - tangent * hint.dot(tangent)).normalize_or_zero()
}

fn close_frame_loop(entries: &mut [ArcEntry], total: f32, up_hint: Vec3) {
    let Some(first) = entries.first().copied() else {
        return;
    };
    let Some(last) = entries.last().copied() else {
        return;
    };
    let tangent = tangent_or_fallback(last.tangent, first.tangent);
    let from = orthogonal_up(tangent, last.up, up_hint);
    let to = orthogonal_up(tangent, first.up, up_hint);
    let seam_angle = tangent.dot(from.cross(to)).atan2(from.dot(to));
    if !seam_angle.is_finite() || seam_angle.abs() <= 1e-6 {
        return;
    }
    for entry in entries.iter_mut().skip(1) {
        let weight = (entry.distance / total).clamp(0.0, 1.0);
        let q = Quat::from_axis_angle(entry.tangent, seam_angle * weight);
        entry.up = orthogonal_up(entry.tangent, q * entry.up, up_hint);
    }
}

fn transport_up(previous: Vec3, tangent: Vec3, up: Vec3, up_hint: Vec3) -> Vec3 {
    let previous = tangent_or_fallback(previous, tangent);
    let tangent = tangent_or_fallback(tangent, previous);
    let cross = previous.cross(tangent);
    let cross_len = cross.length();
    let dot = previous.dot(tangent).clamp(-1.0, 1.0);
    let transported = if cross_len > 1e-6 && cross_len.is_finite() {
        let axis = cross / cross_len;
        let angle = cross_len.atan2(dot);
        Quat::from_axis_angle(axis, angle) * up
    } else {
        // Parallel and anti-parallel tangents keep the same perpendicular
        // up vector. For the 180° case this avoids an arbitrary flip.
        up
    };
    orthogonal_up(tangent, transported, up_hint)
}

fn frame_from_up(tangent: Vec3, up: Vec3, up_hint: Vec3, roll: f32) -> (Vec3, Vec3) {
    let tangent = tangent_or_fallback(tangent, Vec3::Z);
    let mut up = orthogonal_up(tangent, up, up_hint);
    let mut right = up.cross(tangent).normalize_or_zero();
    if !right.is_finite() || right.length_squared() < 0.5 {
        let (fallback_right, fallback_up) = frame(tangent, up_hint, 0.0);
        right = fallback_right;
        up = fallback_up;
    } else {
        up = tangent.cross(right).normalize_or_zero();
    }
    if roll.is_finite() && roll.abs() > 1e-7 {
        let q = Quat::from_axis_angle(tangent, roll);
        right = q * right;
        up = q * up;
    }
    (right, up)
}

fn frame(tangent: Vec3, up_hint: Vec3, roll: f32) -> (Vec3, Vec3) {
    let tangent = tangent_or_fallback(tangent, Vec3::Z);
    let mut hint = up_hint.normalize_or_zero();
    if hint.length_squared() < 0.5 || tangent.dot(hint).abs() > 0.98 {
        hint = if tangent.dot(Vec3::Y).abs() < 0.98 {
            Vec3::Y
        } else {
            Vec3::X
        };
    }
    let mut right = hint.cross(tangent).normalize_or_zero();
    if right.length_squared() < 0.5 {
        right = Vec3::X;
    }
    let mut up = tangent.cross(right).normalize_or_zero();
    if roll.is_finite() && roll.abs() > 1e-7 {
        let q = Quat::from_axis_angle(tangent, roll);
        right = q * right;
        up = q * up;
    }
    (right, up)
}

fn segment_param(spline: &SceneSpline, u: f32) -> (usize, f32) {
    let segments = segment_count(spline).max(1);
    let u = u.clamp(0.0, 1.0);
    if u >= 1.0 {
        return (segments - 1, 1.0);
    }
    let x = u * segments as f32;
    let segment = (x.floor() as usize).min(segments - 1);
    (segment, x - segment as f32)
}

fn point(spline: &SceneSpline, index: isize) -> SplinePoint {
    let n = spline.points.len() as isize;
    if n == 0 {
        return SplinePoint::default();
    }
    let i = if spline.closed {
        index.rem_euclid(n)
    } else {
        index.clamp(0, n - 1)
    } as usize;
    spline.points[i]
}

fn eval_local_segment(spline: &SceneSpline, segment: usize, t: f32) -> (Vec3, Vec3, f32, f32) {
    let t = t.clamp(0.0, 1.0);
    let a = point(spline, segment as isize);
    let b = point(spline, segment as isize + 1);
    let p1 = Vec3::from_array(a.position);
    let p2 = Vec3::from_array(b.position);

    let (position, derivative) = match spline.interpolation {
        SplineInterpolation::Linear => (p1.lerp(p2, t), p2 - p1),
        SplineInterpolation::CatmullRom => {
            let p0 = Vec3::from_array(point(spline, segment as isize - 1).position);
            let p3 = Vec3::from_array(point(spline, segment as isize + 2).position);
            let t2 = t * t;
            let t3 = t2 * t;
            let position = 0.5
                * (2.0 * p1
                    + (-p0 + p2) * t
                    + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2
                    + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t3);
            let derivative = 0.5
                * ((-p0 + p2)
                    + 2.0 * (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t
                    + 3.0 * (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t2);
            (position, derivative)
        }
        SplineInterpolation::Bezier => {
            let c1 = p1 + Vec3::from_array(a.out_handle);
            let c2 = p2 + Vec3::from_array(b.in_handle);
            let mt = 1.0 - t;
            let position = p1 * (mt * mt * mt)
                + c1 * (3.0 * mt * mt * t)
                + c2 * (3.0 * mt * t * t)
                + p2 * (t * t * t);
            let derivative = (c1 - p1) * (3.0 * mt * mt)
                + (c2 - c1) * (6.0 * mt * t)
                + (p2 - c2) * (3.0 * t * t);
            (position, derivative)
        }
    };

    let roll = a.roll + shortest_angle_delta(a.roll, b.roll) * t;
    let scale = a.scale + (b.scale - a.scale) * t;
    (position, derivative, roll, scale)
}

fn shortest_angle_delta(from: f32, to: f32) -> f32 {
    let mut d = (to - from) % std::f32::consts::TAU;
    if d > std::f32::consts::PI {
        d -= std::f32::consts::TAU;
    } else if d < -std::f32::consts::PI {
        d += std::f32::consts::TAU;
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{SceneSpline, SplineInterpolation, SplinePoint};

    fn point3(x: f32, y: f32, z: f32) -> SplinePoint {
        SplinePoint {
            position: [x, y, z],
            ..Default::default()
        }
    }

    #[test]
    fn revision_changes_with_geometry_and_world_transform() {
        let mut spline = SceneSpline {
            interpolation: SplineInterpolation::Linear,
            points: vec![point3(0.0, 0.0, 0.0), point3(2.0, 0.0, 0.0)],
            ..Default::default()
        };
        let a = revision_key(&spline, Mat4::IDENTITY);
        spline.points[1].position[0] = 3.0;
        let b = revision_key(&spline, Mat4::IDENTITY);
        let c = revision_key(&spline, Mat4::from_translation(Vec3::new(1.0, 0.0, 0.0)));
        assert_ne!(a, 0);
        assert_ne!(a, b);
        assert_ne!(b, c);
    }

    #[test]
    fn linear_length_and_distance_sampling_are_world_space() {
        let spline = SceneSpline {
            interpolation: SplineInterpolation::Linear,
            points: vec![point3(0.0, 0.0, 0.0), point3(2.0, 0.0, 0.0)],
            ..Default::default()
        };
        let world = Mat4::from_scale(Vec3::new(2.0, 1.0, 1.0));
        assert!((world_length(&spline, world) - 4.0).abs() < 1e-4);
        let s = sample_world_distance(&spline, world, 1.0).unwrap();
        assert!((s.position.x - 1.0).abs() < 1e-4);
        assert!(s.tangent.dot(Vec3::X) > 0.999);
    }

    #[test]
    fn cheap_position_matches_full_normalized_sample() {
        let spline = SceneSpline {
            interpolation: SplineInterpolation::CatmullRom,
            points: vec![
                point3(0.0, 0.0, 0.0),
                point3(1.0, 2.0, 0.0),
                point3(3.0, 1.0, 0.0),
                point3(5.0, 0.0, 0.0),
            ],
            ..Default::default()
        };
        let world = Mat4::from_scale_rotation_translation(
            Vec3::new(2.0, 1.0, 0.5),
            Quat::from_rotation_y(0.4),
            Vec3::new(3.0, 1.0, -2.0),
        );
        for u in [0.0, 0.13, 0.5, 0.91, 1.0] {
            let cheap = world_position_normalized(&spline, world, u).unwrap();
            let full = sample_world_normalized(&spline, world, u).unwrap().position;
            assert!(
                cheap.abs_diff_eq(full, 1e-5),
                "u={u}: {cheap:?} != {full:?}"
            );
        }
    }

    #[test]
    fn catmull_rom_bends_between_points() {
        let spline = SceneSpline {
            interpolation: SplineInterpolation::CatmullRom,
            points: vec![
                point3(0.0, 0.0, 0.0),
                point3(1.0, 1.0, 0.0),
                point3(2.0, 0.0, 0.0),
                point3(3.0, 0.0, 0.0),
            ],
            ..Default::default()
        };
        let s = sample_world_normalized(&spline, Mat4::IDENTITY, 0.5).unwrap();
        assert!(s.position.y > 0.35, "catmull sample={s:?}");
        assert!(s.tangent.is_finite());
    }

    #[test]
    fn bezier_handles_affect_shape() {
        let mut a = point3(0.0, 0.0, 0.0);
        a.out_handle = [0.0, 2.0, 0.0];
        let mut b = point3(2.0, 0.0, 0.0);
        b.in_handle = [0.0, 2.0, 0.0];
        let spline = SceneSpline {
            interpolation: SplineInterpolation::Bezier,
            points: vec![a, b],
            ..Default::default()
        };
        let s = sample_world_normalized(&spline, Mat4::IDENTITY, 0.5).unwrap();
        assert!(s.position.y > 1.4);
    }

    #[test]
    fn roll_and_scale_are_interpolated_into_frame() {
        let mut a = point3(0.0, 0.0, 0.0);
        a.scale = 1.0;
        let mut b = point3(2.0, 0.0, 0.0);
        b.roll = std::f32::consts::FRAC_PI_2;
        b.scale = 3.0;
        let spline = SceneSpline {
            interpolation: SplineInterpolation::Linear,
            points: vec![a, b],
            ..Default::default()
        };

        let middle = sample_world_normalized(&spline, Mat4::IDENTITY, 0.5).unwrap();
        assert!((middle.scale - 2.0).abs() < 1e-5);
        assert!((middle.roll - std::f32::consts::FRAC_PI_4).abs() < 1e-5);
        assert!(middle.tangent.dot(Vec3::X) > 0.999);

        let end = sample_world_normalized(&spline, Mat4::IDENTITY, 1.0).unwrap();
        assert!(end.up.dot(Vec3::Z) > 0.999, "rolled frame={end:?}");
        assert!((end.scale - 3.0).abs() < 1e-5);
    }

    #[test]
    fn world_bounds_include_curve_bulge() {
        let mut a = point3(0.0, 0.0, 0.0);
        a.out_handle = [0.0, 4.0, 0.0];
        let mut b = point3(2.0, 0.0, 0.0);
        b.in_handle = [0.0, 4.0, 0.0];
        let spline = SceneSpline {
            interpolation: SplineInterpolation::Bezier,
            points: vec![a, b],
            ..Default::default()
        };
        let (center, radius) = world_bounds(&spline, Mat4::IDENTITY).unwrap();
        assert!(center.y > 1.0, "center={center:?}");
        assert!(radius > 1.0);
    }

    #[test]
    fn transported_frame_stays_continuous_on_3d_path() {
        let spline = SceneSpline {
            interpolation: SplineInterpolation::CatmullRom,
            points: vec![
                point3(0.0, 0.0, 0.0),
                point3(1.0, 1.0, 0.0),
                point3(1.2, 3.0, 0.8),
                point3(0.2, 5.0, 1.2),
                point3(-1.0, 6.0, 0.0),
            ],
            ..Default::default()
        };
        let mut previous = sample_world_normalized(&spline, Mat4::IDENTITY, 0.0)
            .unwrap()
            .up;
        for step in 1..=100 {
            let sample =
                sample_world_normalized(&spline, Mat4::IDENTITY, step as f32 / 100.0).unwrap();
            assert!(
                previous.dot(sample.up) > 0.0,
                "frame flipped at step {step}: {previous:?} -> {:?}",
                sample.up
            );
            assert!(sample.up.dot(sample.tangent).abs() < 1e-4);
            previous = sample.up;
        }
    }

    #[test]
    fn closed_smooth_path_has_no_frame_seam() {
        let spline = SceneSpline {
            interpolation: SplineInterpolation::CatmullRom,
            closed: true,
            points: vec![
                point3(3.0, 0.0, 0.0),
                point3(0.0, 2.0, 3.0),
                point3(-3.0, 0.0, 0.0),
                point3(0.0, -2.0, -3.0),
            ],
            ..Default::default()
        };
        let a = sample_world_normalized(&spline, Mat4::IDENTITY, 0.0).unwrap();
        let b = sample_world_normalized(&spline, Mat4::IDENTITY, 1.0).unwrap();
        assert!(a.position.abs_diff_eq(b.position, 1e-5));
        assert!(a.tangent.dot(b.tangent) > 0.999);
        assert!(a.up.dot(b.up) > 0.999);
        assert!(a.right.dot(b.right) > 0.999);
    }

    #[test]
    fn non_finite_queries_fail_safe() {
        let spline = SceneSpline {
            interpolation: SplineInterpolation::Linear,
            points: vec![point3(0.0, 0.0, 0.0), point3(2.0, 0.0, 0.0)],
            ..Default::default()
        };
        let by_t = sample_world_normalized(&spline, Mat4::IDENTITY, f32::NAN).unwrap();
        let by_d = sample_world_distance(&spline, Mat4::IDENTITY, f32::INFINITY).unwrap();
        assert!(by_t.position.abs_diff_eq(Vec3::ZERO, 1e-6));
        assert!(by_d.position.abs_diff_eq(Vec3::ZERO, 1e-6));
        assert!(closest_world(&spline, Mat4::IDENTITY, Vec3::splat(f32::NAN)).is_none());

        let invalid = Mat4::from_cols_array(&[
            f32::NAN,
            0.0,
            0.0,
            0.0,
            0.0,
            1.0,
            0.0,
            0.0,
            0.0,
            0.0,
            1.0,
            0.0,
            0.0,
            0.0,
            0.0,
            1.0,
        ]);
        assert!(sample_world_normalized(&spline, invalid, 0.5).is_none());
        assert!(world_bounds(&spline, invalid).is_none());

        let mut bad_point = spline.clone();
        bad_point.points[1].position[0] = f32::NAN;
        assert!(sample_world_distance(&bad_point, Mat4::IDENTITY, 1.0).is_none());
        assert!(world_position_normalized(&bad_point, Mat4::IDENTITY, 0.5).is_none());
    }

    #[test]
    fn closed_distance_wraps_and_closest_refines() {
        let spline = SceneSpline {
            interpolation: SplineInterpolation::Linear,
            closed: true,
            points: vec![
                point3(0.0, 0.0, 0.0),
                point3(2.0, 0.0, 0.0),
                point3(2.0, 0.0, 2.0),
                point3(0.0, 0.0, 2.0),
            ],
            ..Default::default()
        };
        let len = world_length(&spline, Mat4::IDENTITY);
        assert!((len - 8.0).abs() < 1e-3);
        let a = sample_world_distance(&spline, Mat4::IDENTITY, 1.0).unwrap();
        let b = sample_world_distance(&spline, Mat4::IDENTITY, len + 1.0).unwrap();
        assert!(a.position.distance(b.position) < 1e-4);

        let c = closest_world(&spline, Mat4::IDENTITY, Vec3::new(1.1, 0.0, -0.5)).unwrap();
        assert!(c.distance_to_curve < 0.51);
        assert!((c.sample.position.x - 1.1).abs() < 0.06);
    }
}
