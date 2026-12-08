//! Retarget skeleton animation clips across different joint layouts.
//!
//! Retargeting is a baking operation: sampled source poses are converted to
//! target-local TRS using rest-pose model-space calibration. The resulting
//! Clip uses target joint indices, so the existing animation controller,
//! NLA, GPU skinning and save pipeline do not need a runtime special case.
use super::{Channel, ChannelTarget, ChannelValues, Clip, Interpolation, LocalTransform, Skeleton};
use glam::{Quat, Vec3};

/// Per-target-joint source indices. Unmapped target joints retain rest pose.
/// Explicit name pairs override automatic matching, without assuming
/// identical joint indices or rest orientations.
#[derive(Clone, Debug)]
pub struct RetargetMap {
    target_to_source: Vec<Option<usize>>,
    pub translation_scale: f32,
}

fn canonical(name: &str) -> String {
    let tail = name.rsplit([':', '|']).next().unwrap_or(name);
    let mut s: String = tail
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    for prefix in ["mixamorig", "bip001", "bip01", "armature"] {
        if let Some(tail) = s.strip_prefix(prefix) {
            s = tail.to_owned();
        }
    }
    s
}

fn alias(name: &str) -> String {
    let s = canonical(name);
    // Common authoring conventions; exact name matching always has priority.
    match s.as_str() {
        "pelvis" | "hip" | "hips" => "hips".into(),
        "spine01" | "spine1" => "spine1".into(),
        "spine02" | "spine2" => "spine2".into(),
        "spine03" | "spine3" | "chest" => "chest".into(),
        "leftupperarm" | "upperarml" | "lupperarm" | "leftarm" => "leftupperarm".into(),
        "rightupperarm" | "upperarmr" | "rupperarm" | "rightarm" => "rightupperarm".into(),
        "leftforearm" | "leftlowerarm" | "lowerarml" | "forearml" => "leftforearm".into(),
        "rightforearm" | "rightlowerarm" | "lowerarmr" | "forearmr" => "rightforearm".into(),
        "leftupleg" | "leftthigh" | "thighl" | "uplegl" => "leftthigh".into(),
        "rightupleg" | "rightthigh" | "thighr" | "uplegr" => "rightthigh".into(),
        "leftleg" | "leftcalf" | "calfl" | "lowerlegl" => "leftcalf".into(),
        "rightleg" | "rightcalf" | "calfr" | "lowerlegr" => "rightcalf".into(),
        "leftfoot" | "footl" => "leftfoot".into(),
        "rightfoot" | "footr" => "rightfoot".into(),
        "lefthand" | "handl" => "lefthand".into(),
        "righthand" | "handr" => "righthand".into(),
        _ => s,
    }
}

fn validate_skeleton(s: &Skeleton) -> Result<(), String> {
    let n = s.num_joints();
    if n == 0 || n > super::MAX_JOINTS || s.names.len() != n || s.rest_local.len() != n {
        return Err(format!("некорректная раскладка скелета «{}»", s.name));
    }
    for (i, &p) in s.parents.iter().enumerate() {
        if p < -1 || p >= i as i32 {
            return Err(format!("скелет «{}»: неверный родитель кости {i}", s.name));
        }
    }
    if s.rest_local
        .iter()
        .any(|t| !t.t.is_finite() || !t.r.is_finite() || !t.s.is_finite())
    {
        return Err(format!("скелет «{}» содержит NaN/Inf", s.name));
    }
    Ok(())
}

fn global_rotations(s: &Skeleton, pose: &[LocalTransform]) -> Vec<Quat> {
    let mut out = Vec::with_capacity(s.num_joints());
    for (i, transform) in pose.iter().enumerate().take(s.num_joints()) {
        let q = if s.parents[i] >= 0 {
            out[s.parents[i] as usize] * transform.r
        } else {
            transform.r
        };
        out.push(q.normalize());
    }
    out
}

fn skeleton_extent(s: &Skeleton) -> f32 {
    let model = s.model_pose(&s.rest_local);
    let roots: Vec<Vec3> = s
        .parents
        .iter()
        .enumerate()
        .filter_map(|(i, &p)| (p < 0).then_some(model[i].transform_point3(Vec3::ZERO)))
        .collect();
    model
        .iter()
        .map(|m| {
            let p = m.transform_point3(Vec3::ZERO);
            roots.iter().map(|r| p.distance(*r)).fold(0.0, f32::max)
        })
        .fold(0.0, f32::max)
}

impl RetargetMap {
    /// Match by exact/case-insensitive normalized bone name, then by a
    /// small explicit set of common humanoid aliases. Ambiguous source
    /// names are never silently selected.
    pub fn auto(source: &Skeleton, target: &Skeleton) -> Result<Self, String> {
        Self::with_overrides(source, target, &[])
    }

    /// Overrides are (source bone name, target bone name), preserving the
    /// target skeleton's native joint order. This also supports non-humanoids.
    pub fn with_overrides(
        source: &Skeleton,
        target: &Skeleton,
        overrides: &[(String, String)],
    ) -> Result<Self, String> {
        validate_skeleton(source)?;
        validate_skeleton(target)?;
        let mut target_to_source = vec![None; target.num_joints()];
        let mut claimed = vec![false; source.num_joints()];
        // Exact matching pass.
        for (ti, name) in target.names.iter().enumerate() {
            let key = canonical(name);
            let candidates: Vec<usize> = source
                .names
                .iter()
                .enumerate()
                .filter_map(|(si, n)| (canonical(n) == key && !claimed[si]).then_some(si))
                .collect();
            if candidates.len() == 1 {
                target_to_source[ti] = Some(candidates[0]);
                claimed[candidates[0]] = true;
            }
        }
        // Alias pass; conflicting candidates remain unmapped.
        for (ti, name) in target.names.iter().enumerate() {
            if target_to_source[ti].is_some() {
                continue;
            }
            let key = alias(name);
            let candidates: Vec<usize> = source
                .names
                .iter()
                .enumerate()
                .filter_map(|(si, n)| (alias(n) == key && !claimed[si]).then_some(si))
                .collect();
            if candidates.len() == 1 {
                target_to_source[ti] = Some(candidates[0]);
                claimed[candidates[0]] = true;
            }
        }
        for (source_name, target_name) in overrides {
            let find = |names: &[String], name: &str| {
                names.iter().position(|n| n == name).or_else(|| {
                    let key = canonical(name);
                    let ids: Vec<_> = names
                        .iter()
                        .enumerate()
                        .filter_map(|(i, n)| (canonical(n) == key).then_some(i))
                        .collect();
                    (ids.len() == 1)
                        .then_some(ids)
                        .and_then(|v| v.first().copied())
                })
            };
            let si = find(&source.names, source_name)
                .ok_or_else(|| format!("исходная кость «{source_name}» не найдена"))?;
            let ti = find(&target.names, target_name)
                .ok_or_else(|| format!("целевая кость «{target_name}» не найдена"))?;
            for entry in &mut target_to_source {
                if *entry == Some(si) {
                    *entry = None;
                }
            }
            target_to_source[ti] = Some(si);
        }
        if target_to_source.iter().all(Option::is_none) {
            return Err("нет совпадающих костей; задайте явное соответствие".into());
        }
        let src_extent = skeleton_extent(source);
        let dst_extent = skeleton_extent(target);
        let translation_scale = if src_extent > 1e-5 && dst_extent > 1e-5 {
            (dst_extent / src_extent).clamp(0.01, 100.0)
        } else {
            1.0
        };
        Ok(Self {
            target_to_source,
            translation_scale,
        })
    }

    pub fn mapped_joints(&self) -> usize {
        self.target_to_source.iter().flatten().count()
    }

    pub fn source_for_target(&self, target_joint: usize) -> Option<usize> {
        self.target_to_source.get(target_joint).copied().flatten()
    }

    /// Bake one source Clip into target joint indices. Samples at 60 Hz
    /// plus every original key (including pre-step samples). Events,
    /// curve tracks and sync-group metadata are copied unchanged.
    pub fn retarget_clip(
        &self,
        source: &Skeleton,
        target: &Skeleton,
        clip: &Clip,
    ) -> Result<Clip, String> {
        validate_skeleton(source)?;
        validate_skeleton(target)?;
        if self.target_to_source.len() != target.num_joints() {
            return Err("ретаргет-профиль не соответствует целевому скелету".into());
        }
        if !self.translation_scale.is_finite() || self.translation_scale <= 0.0 {
            return Err("неверный масштаб ретаргетинга".into());
        }
        if clip.root_motion && self.target_to_source.first().copied().flatten() != Some(0) {
            return Err("Root Motion требует соответствия корней source[0] → target[0]".into());
        }
        if !clip.duration.is_finite() || clip.duration < 0.0 || clip.duration > 300.0 {
            return Err("некорректная длительность клипа".into());
        }
        for channel in &clip.channels {
            if channel.target == ChannelTarget::MorphWeights {
                continue;
            }
            let count = match &channel.values {
                ChannelValues::Vec3(v) => v.len(),
                ChannelValues::Quat(v) => v.len(),
                ChannelValues::Weights(v) => v.len(),
            };
            if channel.joint as usize >= source.num_joints()
                || count != channel.times.len()
                || channel.times.iter().any(|t| !t.is_finite())
            {
                return Err("некорректный канал исходного клипа".into());
            }
        }
        let mut times = vec![0.0, clip.duration];
        let ticks = (clip.duration * 60.0).ceil() as usize;
        for i in 1..ticks {
            times.push(i as f32 * clip.duration / ticks as f32);
        }
        for ch in &clip.channels {
            for &t in &ch.times {
                times.push(t.clamp(0.0, clip.duration));
                if ch.interp == Interpolation::Step && t > 1e-4 {
                    times.push((t - 1e-4).max(0.0));
                }
            }
        }
        times.sort_by(f32::total_cmp);
        times.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
        let src_rest_global = global_rotations(source, &source.rest_local);
        let tgt_rest_global = global_rotations(target, &target.rest_local);
        let mut tracks: Vec<(usize, bool, bool, bool, Vec<Vec3>, Vec<Quat>, Vec<Vec3>)> =
            Vec::new();
        let any_rotation = clip
            .channels
            .iter()
            .any(|c| c.target == ChannelTarget::Rotation);
        for (ti, mapping) in self.target_to_source.iter().enumerate() {
            let Some(si) = *mapping else {
                continue;
            };
            let tr = clip
                .channels
                .iter()
                .any(|c| c.joint as usize == si && c.target == ChannelTarget::Translation);
            let sc = clip
                .channels
                .iter()
                .any(|c| c.joint as usize == si && c.target == ChannelTarget::Scale);
            if any_rotation || tr || sc {
                tracks.push((ti, tr, any_rotation, sc, Vec::new(), Vec::new(), Vec::new()));
            }
        }
        for &t in &times {
            let mut source_pose = source.rest_local.clone();
            clip.sample(t, &mut source_pose);
            let src_global = global_rotations(source, &source_pose);
            let mut target_pose = target.rest_local.clone();
            let mut tgt_global = Vec::<Quat>::with_capacity(target.num_joints());
            for (ti, mapping) in self.target_to_source.iter().enumerate() {
                if let Some(si) = *mapping {
                    if si >= source.num_joints() {
                        return Err("некорректный индекс source joint в ретаргет-профиле".into());
                    }
                    let desired =
                        (src_global[si] * src_rest_global[si].inverse() * tgt_rest_global[ti])
                            .normalize();
                    let p = target.parents[ti];
                    let parent_rot = if p >= 0 {
                        tgt_global[p as usize]
                    } else {
                        Quat::IDENTITY
                    };
                    target_pose[ti].r = (parent_rot.inverse() * desired).normalize();
                    let source_delta = source_pose[si].t - source.rest_local[si].t;
                    let world_offset = if source.parents[si] >= 0 {
                        src_global[source.parents[si] as usize] * source_delta
                    } else {
                        source_delta
                    };
                    let local_delta = parent_rot.inverse() * world_offset;
                    target_pose[ti].t += local_delta * self.translation_scale;
                    for k in 0..3 {
                        let src_base = source.rest_local[si].s[k];
                        if src_base.abs() > 1e-6 {
                            target_pose[ti].s[k] *= source_pose[si].s[k] / src_base;
                        }
                    }
                }
                let p = target.parents[ti];
                let world_rot = if p >= 0 {
                    tgt_global[p as usize] * target_pose[ti].r
                } else {
                    target_pose[ti].r
                };
                tgt_global.push(world_rot.normalize());
            }
            for (ti, tr, rot, sc, positions, rotations, scales) in &mut tracks {
                let pose = target_pose[*ti];
                if *tr {
                    positions.push(pose.t);
                }
                if *rot {
                    let q = if rotations.last().is_some_and(|prev| prev.dot(pose.r) < 0.0) {
                        -pose.r
                    } else {
                        pose.r
                    };
                    rotations.push(q);
                }
                if *sc {
                    scales.push(pose.s);
                }
            }
        }
        let mut channels = Vec::new();
        for (ti, tr, rot, sc, positions, rotations, scales) in tracks {
            if tr {
                channels.push(Channel {
                    joint: ti as u16,
                    target: ChannelTarget::Translation,
                    interp: Interpolation::Linear,
                    times: times.clone(),
                    values: ChannelValues::Vec3(positions),
                });
            }
            if rot {
                channels.push(Channel {
                    joint: ti as u16,
                    target: ChannelTarget::Rotation,
                    interp: Interpolation::Linear,
                    times: times.clone(),
                    values: ChannelValues::Quat(rotations),
                });
            }
            if sc {
                channels.push(Channel {
                    joint: ti as u16,
                    target: ChannelTarget::Scale,
                    interp: Interpolation::Linear,
                    times: times.clone(),
                    values: ChannelValues::Vec3(scales),
                });
            }
        }
        Ok(Clip {
            name: clip.name.clone(),
            duration: clip.duration,
            channels,
            events: clip.events.clone(),
            root_motion: clip.root_motion,
            sync_group: clip.sync_group.clone(),
            curves: clip.curves.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Mat4;

    fn skeleton(name: &str, root: &str, end: &str, length: f32, rest: Quat) -> Skeleton {
        Skeleton {
            name: name.into(),
            parents: vec![-1, 0],
            names: vec![root.into(), end.into()],
            rest_local: vec![
                LocalTransform::default(),
                LocalTransform {
                    t: Vec3::Y * length,
                    r: rest,
                    s: Vec3::ONE,
                },
            ],
            inverse_binds: vec![Mat4::IDENTITY; 2],
        }
    }

    fn movement() -> Clip {
        Clip {
            name: "walk".into(),
            duration: 1.0,
            channels: vec![
                Channel {
                    joint: 0,
                    target: ChannelTarget::Translation,
                    interp: Interpolation::Linear,
                    times: vec![0.0, 1.0],
                    values: ChannelValues::Vec3(vec![Vec3::ZERO, Vec3::X]),
                },
                Channel {
                    joint: 1,
                    target: ChannelTarget::Rotation,
                    interp: Interpolation::Linear,
                    times: vec![0.0, 1.0],
                    values: ChannelValues::Quat(vec![Quat::IDENTITY, Quat::from_rotation_z(1.0)]),
                },
            ],
            events: vec![super::super::AnimEvent {
                name: "footstep".into(),
                t: 0.5,
                t_end: 0.5,
                custom: "stone".into(),
            }],
            root_motion: true,
            sync_group: Some("locomotion".into()),
            curves: vec![],
        }
    }

    #[test]
    fn auto_aliases_and_scales_root_motion() {
        let src = skeleton("source", "hips", "leftupperarm", 1.0, Quat::IDENTITY);
        let dst = skeleton("target", "pelvis", "upperarm_l", 2.0, Quat::IDENTITY);
        let map = RetargetMap::auto(&src, &dst).unwrap();
        assert_eq!(map.mapped_joints(), 2);
        let clip = map.retarget_clip(&src, &dst, &movement()).unwrap();
        let mut pose = dst.rest_local.clone();
        clip.sample(1.0, &mut pose);
        assert!((pose[0].t.x - 2.0).abs() < 0.01);
        assert!((pose[1].r.to_axis_angle().1 - 1.0).abs() < 0.01);
        assert_eq!(clip.events[0].name, "footstep");
        assert_eq!(clip.sync_group.as_deref(), Some("locomotion"));
    }

    #[test]
    fn explicit_mapping_handles_unrelated_names_and_rotated_rest() {
        let src = skeleton("s", "root_a", "arm_a", 1.0, Quat::IDENTITY);
        let dst = skeleton("t", "root_b", "arm_b", 2.0, Quat::from_rotation_x(0.5));
        assert!(RetargetMap::auto(&src, &dst).is_err());
        let map = RetargetMap::with_overrides(
            &src,
            &dst,
            &[
                ("root_a".into(), "root_b".into()),
                ("arm_a".into(), "arm_b".into()),
            ],
        )
        .unwrap();
        let out = map.retarget_clip(&src, &dst, &movement()).unwrap();
        let mut pose = dst.rest_local.clone();
        out.sample(1.0, &mut pose);
        let global = dst.model_pose(&pose);
        let rest = dst.model_pose(&dst.rest_local);
        let (_, actual, _) = global[1].to_scale_rotation_translation();
        let (_, base, _) = rest[1].to_scale_rotation_translation();
        let delta = actual * base.inverse();
        assert!(delta.dot(Quat::from_rotation_z(1.0)).abs() > 0.999);
    }

    #[test]
    fn root_motion_without_root_mapping_is_rejected() {
        let src = skeleton("source", "root_a", "same", 1.0, Quat::IDENTITY);
        let dst = skeleton("target", "root_b", "same", 1.0, Quat::IDENTITY);
        let map = RetargetMap::auto(&src, &dst).unwrap();
        assert!(map.retarget_clip(&src, &dst, &movement()).is_err());
    }
}
