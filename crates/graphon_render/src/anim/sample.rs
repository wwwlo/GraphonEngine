//! Сэмплинг клипов: impl Clip, sample_*, clip_morphs_at (этап R5: механический вынос из anim.rs без изменения логики).
use super::*;

impl Clip {
    /// Редукция ключей (32e, опция записи .gesk): равномерная
    /// переразметка всех каналов на `hz` Гц — собственный сэмплер клипа,
    /// t = 0 и t = duration сохраняются точно (концевые позы не уплывают).
    /// hz ≤ 0 или нулевая длительность — копия без изменений.
    pub fn resampled(&self, hz: f32) -> Clip {
        if hz <= 0.0 || self.duration <= 0.0 {
            return self.clone();
        }
        let n = ((self.duration * hz).round() as usize).max(1);
        let times: Vec<f32> = (0..=n)
            .map(|k| k as f32 * self.duration / n as f32)
            .collect();
        let channels = self
            .channels
            .iter()
            .map(|ch| Channel {
                joint: ch.joint,
                target: ch.target,
                interp: ch.interp,
                times: times.clone(),
                values: match &ch.values {
                    ChannelValues::Vec3(v) => ChannelValues::Vec3(
                        times
                            .iter()
                            .map(|&t| sample_vec3(v, &ch.times, t, ch.interp))
                            .collect(),
                    ),
                    ChannelValues::Quat(q) => ChannelValues::Quat(
                        times
                            .iter()
                            .map(|&t| sample_quat(q, &ch.times, t, ch.interp))
                            .collect(),
                    ),
                    ChannelValues::Weights(w) => ChannelValues::Weights(
                        times
                            .iter()
                            .map(|&t| sample_weights(w, &ch.times, t, ch.interp))
                            .collect(),
                    ),
                },
            })
            .collect();
        Clip {
            name: self.name.clone(),
            duration: self.duration,
            channels,
            events: self.events.clone(),
            root_motion: self.root_motion,
            sync_group: self.sync_group.clone(),
            curves: self.curves.clone(),
        }
    }

    /// Сэмпла кривой параметра клипа (51g): линейная интерполяция по
    /// ключам, вне списка — кламп на край. Нет кривой с таким именем или
    /// пустой список ключей — 0.
    pub fn curve_at(&self, name: &str, t: f32) -> f32 {
        self.curves
            .iter()
            .find(|c| c.name == name)
            .map(|c| sample_f32(&c.values, &c.times, t))
            .unwrap_or(0.0)
    }

    /// Сэмплирует клип в `out` (заполненный rest-позой): каналы
    /// перезаписывают свои свойства, неанимированные джойнты остаются в rest.
    /// Время клампится на [0, duration].
    pub fn sample(&self, time: f32, out: &mut [LocalTransform]) {
        self.sample_masked(time, out, &[]);
    }

    pub(super) fn sample_masked(&self, time: f32, out: &mut [LocalTransform], collapsed: &[bool]) {
        let t = time.clamp(0.0, self.duration);
        for ch in &self.channels {
            let joint = ch.joint as usize;
            if joint >= out.len() || ch.times.is_empty() || collapsed.get(joint) == Some(&true) {
                continue;
            }
            match (&ch.values, ch.target) {
                (ChannelValues::Vec3(v), ChannelTarget::Translation) => {
                    out[joint].t = sample_vec3(v, &ch.times, t, ch.interp);
                }
                (ChannelValues::Vec3(v), ChannelTarget::Scale) => {
                    out[joint].s = sample_vec3(v, &ch.times, t, ch.interp);
                }
                (ChannelValues::Quat(q), ChannelTarget::Rotation) => {
                    out[joint].r = sample_quat(q, &ch.times, t, ch.interp);
                }
                _ => {} // тип значения не совпал с целью — битый файл, пропуск
            }
        }
    }
}

/// Reduce redundant animation keys before building a runtime clip asset.
/// Endpoints and Step discontinuities are preserved. For Linear channels,
/// every removed key must lie within `tolerance` of interpolation between
/// retained keys (translation/scale in local units, rotation in radians).
impl Clip {
    pub fn reduce_redundant_keys(&mut self, tolerance: f32) -> usize {
        if !tolerance.is_finite() || tolerance < 0.0 {
            return 0;
        }
        let mut removed = 0;
        for channel in &mut self.channels {
            let count = channel.times.len();
            let matches_count = match &channel.values {
                ChannelValues::Vec3(values) => values.len() == count,
                ChannelValues::Quat(values) => values.len() == count,
                ChannelValues::Weights(values) => values.len() == count,
            };
            let values_finite = match &channel.values {
                ChannelValues::Vec3(v) => v.iter().all(|value| value.is_finite()),
                ChannelValues::Quat(v) => v.iter().all(|value| value.is_finite()),
                ChannelValues::Weights(v) => v.iter().flatten().all(|value| value.is_finite()),
            };
            if count < 2
                || !matches_count
                || !values_finite
                || channel.times.iter().any(|t| !t.is_finite())
                || channel.times.windows(2).any(|w| w[0] >= w[1])
            {
                continue;
            }

            let mut keep = vec![0usize];
            match channel.interp {
                Interpolation::Step => {
                    for index in 1..count {
                        if !channel_keys_equal(channel, *keep.last().unwrap(), index) {
                            keep.push(index);
                        }
                    }
                }
                Interpolation::Linear => {
                    // Ramer-Douglas-Peucker in the channel interpolation metric:
                    // a linear track collapses in one pass rather than O(n²).
                    keep.push(count - 1);
                    let mut segments = vec![(0, count - 1)];
                    while let Some((start, end)) = segments.pop() {
                        let worst = ((start + 1)..end)
                            .map(|index| {
                                (
                                    index,
                                    channel_interpolation_error(channel, start, end, index),
                                )
                            })
                            .max_by(|a, b| a.1.total_cmp(&b.1));
                        if let Some((index, error)) = worst {
                            if error > tolerance {
                                keep.push(index);
                                segments.push((start, index));
                                segments.push((index, end));
                            }
                        }
                    }
                    keep.sort_unstable();
                }
            }
            if keep.len() == count {
                continue;
            }
            removed += count - keep.len();
            let mut flags = vec![false; count];
            for index in keep {
                flags[index] = true;
            }
            channel.times = std::mem::take(&mut channel.times)
                .into_iter()
                .enumerate()
                .filter_map(|(i, v)| flags[i].then_some(v))
                .collect();
            match &mut channel.values {
                ChannelValues::Vec3(values) => {
                    *values = std::mem::take(values)
                        .into_iter()
                        .enumerate()
                        .filter_map(|(i, v)| flags[i].then_some(v))
                        .collect();
                }
                ChannelValues::Quat(values) => {
                    *values = std::mem::take(values)
                        .into_iter()
                        .enumerate()
                        .filter_map(|(i, v)| flags[i].then_some(v))
                        .collect();
                }
                ChannelValues::Weights(values) => {
                    *values = std::mem::take(values)
                        .into_iter()
                        .enumerate()
                        .filter_map(|(i, v)| flags[i].then_some(v))
                        .collect();
                }
            }
        }
        removed
    }
}

fn channel_keys_equal(channel: &Channel, a: usize, b: usize) -> bool {
    // STEP edges are semantic discontinuities, not approximate keyframes.
    // Only collapse bit-identical values, even when the linear tolerance
    // permits larger visual errors.
    match &channel.values {
        ChannelValues::Vec3(v) => v[a] == v[b],
        ChannelValues::Quat(v) => v[a] == v[b],
        ChannelValues::Weights(v) => v[a] == v[b],
    }
}

fn channel_interpolation_error(channel: &Channel, start: usize, end: usize, index: usize) -> f32 {
    let alpha =
        (channel.times[index] - channel.times[start]) / (channel.times[end] - channel.times[start]);
    match &channel.values {
        ChannelValues::Vec3(values) => values[start]
            .lerp(values[end], alpha)
            .distance(values[index]),
        ChannelValues::Quat(values) => {
            let predicted = values[start].slerp(values[end], alpha);
            2.0 * predicted.dot(values[index]).abs().clamp(0.0, 1.0).acos()
        }
        ChannelValues::Weights(values) => {
            let a = &values[start];
            let b = &values[end];
            let current = &values[index];
            (0..a.len().max(b.len()).max(current.len()))
                .map(|i| {
                    let first = a.get(i).copied().unwrap_or(0.0);
                    let last = b.get(i).copied().unwrap_or(0.0);
                    (first + (last - first) * alpha - current.get(i).copied().unwrap_or(0.0)).abs()
                })
                .fold(0.0, f32::max)
        }
    }
}

/// Значение vec3-канала в момент t (кламп за краями ключей). Канал с
/// одним ключом держит его значение везде (ключ «в позе» редактора, 53).
pub(crate) fn sample_vec3(values: &[Vec3], times: &[f32], t: f32, interp: Interpolation) -> Vec3 {
    if values.len() < 2 {
        return values.first().copied().unwrap_or(Vec3::ZERO);
    }
    match interp {
        // Step: значение «прыгает» в момент ключа и держится до следующего.
        Interpolation::Step => values[step_index(times, t)],
        Interpolation::Linear => {
            let (i, alpha) = key_segment(times, t);
            values[i].lerp(values[i + 1], alpha)
        }
    }
}

/// Значение quat-канала в момент t (slerp — кратчайшая дуга). Канал с
/// одним ключом держит его значение везде (ключ «в позе», 53).
pub(crate) fn sample_quat(values: &[Quat], times: &[f32], t: f32, interp: Interpolation) -> Quat {
    if values.len() < 2 {
        return values.first().copied().unwrap_or(Quat::IDENTITY);
    }
    match interp {
        Interpolation::Step => values[step_index(times, t)],
        Interpolation::Linear => {
            let (i, alpha) = key_segment(times, t);
            values[i].slerp(values[i + 1], alpha)
        }
    }
}

/// Морф-веса (51d) в момент t: компоненты (список морфов) интерполируются
/// независимо, покомпонентный lerp; короткие ключи дополняются нулями.
pub(crate) fn sample_weights(
    values: &[Vec<f32>],
    times: &[f32],
    t: f32,
    interp: Interpolation,
) -> Vec<f32> {
    let n = values.iter().map(|v| v.len()).max().unwrap_or(0);
    let at = |v: &[f32], i: usize| -> f32 { v.get(i).copied().unwrap_or(0.0) };
    if values.len() < 2 {
        return (0..n).map(|k| at(&values[0], k)).collect();
    }
    match interp {
        Interpolation::Step => {
            let i = step_index(times, t);
            (0..n).map(|k| at(&values[i], k)).collect()
        }
        Interpolation::Linear => {
            let (i, alpha) = key_segment(times, t);
            (0..n)
                .map(|k| at(&values[i], k) + (at(&values[i + 1], k) - at(&values[i], k)) * alpha)
                .collect()
        }
    }
}

/// Скалярная кривая (51g) в момент t: линейная интерполяция по ключам,
/// за краями — кламп на концевое значение. Пустые списки — 0.
pub(crate) fn sample_f32(values: &[f32], times: &[f32], t: f32) -> f32 {
    if times.is_empty() || values.is_empty() {
        return 0.0;
    }
    if values.len() < 2 {
        return values[0];
    }
    let at = |i: usize| -> f32 { values.get(i).copied().unwrap_or(0.0) };
    let (i, alpha) = key_segment(times, t);
    at(i) + (at(i + 1) - at(i)) * alpha
}

/// Морф-веса клипа в момент t (51d): цепочка каналов `MorphWeights` свернута
/// в один вектор (клип с несколькими морф-каналами — аддитивные
/// contributions, MVP ограничивается обычным случаем одного канала).
pub fn clip_morphs_at(clip: &Clip, t: f32) -> Vec<f32> {
    let mut out = Vec::new();
    clip_morphs_at_into(clip, t, &mut out);
    out
}

/// Reuse an existing buffer and accumulate morph channels without allocating
/// a temporary array for each channel.
pub fn clip_morphs_at_into(clip: &Clip, t: f32, out: &mut Vec<f32>) {
    out.clear();
    for channel in &clip.channels {
        if channel.target != ChannelTarget::MorphWeights || channel.times.is_empty() {
            continue;
        }
        let ChannelValues::Weights(values) = &channel.values else {
            continue;
        };
        if values.is_empty() {
            continue;
        }
        let len = values.iter().map(Vec::len).max().unwrap_or(0);
        out.resize(out.len().max(len), 0.0);
        let at = |key: usize, index: usize| {
            values
                .get(key)
                .and_then(|v| v.get(index))
                .copied()
                .unwrap_or(0.0)
        };
        if values.len() < 2 {
            for (index, weight) in out.iter_mut().take(len).enumerate() {
                *weight += at(0, index);
            }
            continue;
        }
        match channel.interp {
            Interpolation::Step => {
                let key = step_index(&channel.times, t);
                for (index, weight) in out.iter_mut().take(len).enumerate() {
                    *weight += at(key, index);
                }
            }
            Interpolation::Linear => {
                let (key, alpha) = key_segment(&channel.times, t);
                for (index, weight) in out.iter_mut().take(len).enumerate() {
                    let first = at(key, index);
                    *weight += first + (at(key + 1, index) - first) * alpha;
                }
            }
        }
    }
}

/// Индекс ключа для Step: последний ключ с временем <= t (первый за краем).
pub(crate) fn step_index(times: &[f32], t: f32) -> usize {
    times.partition_point(|time| *time <= t).saturating_sub(1)
}

/// Сегмент ключей под t: (индекс ключа, доля внутри сегмента 0..1).
/// За краями — кламп на первый/последний ключ.
pub(crate) fn key_segment(times: &[f32], t: f32) -> (usize, f32) {
    if t <= times[0] {
        return (0, 0.0);
    }
    let last = times.len() - 1;
    if last == 0 {
        // Единственный ключ: t > times[0] — держим концевое значение.
        return (0, 0.0);
    }
    if t >= times[last] {
        return (last - 1, 1.0);
    }
    // glTF хранит времена по возрастанию; partition_point сохраняет правило
    // «последний ключ <= t» также при дубликатах времён.
    let i = times
        .partition_point(|time| *time <= t)
        .saturating_sub(1)
        .min(last - 1);
    let span = times[i + 1] - times[i];
    let alpha = if span > 1e-9 {
        (t - times[i]) / span
    } else {
        0.0
    };
    (i, alpha.clamp(0.0, 1.0))
}
