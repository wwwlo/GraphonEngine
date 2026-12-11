//! Animation-to-deformable contract. All target positions are in simulation
//! space (world space for the scene runtime). No solver readback is needed.
use crate::{
    preprocess::PreparedMesh,
    solver::{
        step_params::StepOptions,
        uniforms::{Capsule, CapsuleSet, LEGACY_CAPSULE_SET_CAPACITY},
    },
};
use glam::{Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BoneInfluence {
    pub bone: String,
    /// Position in the named bone's bind-local space.
    pub offset: [f32; 3],
    pub weight: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BonePin {
    pub vertex: u32,
    pub influences: Vec<BoneInfluence>,
    /// 1 = hard pin; fractional values specify a render skin/cloth blend.
    pub blend: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BoneCapsule {
    pub bone: String,
    pub start: [f32; 3],
    pub end: [f32; 3],
    pub radius: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HairRoot {
    pub vertex: u32,
    pub segment: u32,
    pub bone: String,
    pub offset: [f32; 3],
    pub director: [f32; 3],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationBinding {
    pub target_entity: u64,
    #[serde(default)]
    pub pins: Vec<BonePin>,
    #[serde(default)]
    pub capsules: Vec<BoneCapsule>,
    #[serde(default)]
    pub hair_roots: Vec<HairRoot>,
}

fn finite(v: [f32; 3]) -> bool {
    v.iter().all(|v| v.is_finite())
}

impl AnimationBinding {
    /// Automatically bind each unassigned rod-chain root to the nearest
    /// skeleton bone in bind pose. Root offsets and directors are transformed
    /// to the bone's local space rather than hardcoded to zero / unit X.
    /// Existing authored pins and roots remain authoritative.
    pub fn auto_map_hair_roots(
        &mut self,
        segments: &[[u32; 2]],
        rest_positions: &[[f32; 3]],
        bind_bones: &BTreeMap<String, Mat4>,
    ) -> Result<usize, String> {
        if bind_bones.is_empty() || segments.is_empty() {
            return Err("hair auto map requires rods and bind bones".into());
        }
        if rest_positions.iter().any(|&p| !finite(p))
            || bind_bones.iter().any(|(name, m)| {
                name.trim().is_empty() || !m.is_finite() || m.determinant().abs() < 1e-10
            })
            || segments
                .iter()
                .flatten()
                .any(|&v| v as usize >= rest_positions.len())
        {
            return Err("invalid hair mesh or bind pose".into());
        }
        let ends: BTreeSet<u32> = segments.iter().map(|edge| edge[1]).collect();
        let mut occupied: BTreeSet<u32> = self
            .pins
            .iter()
            .map(|p| p.vertex)
            .chain(self.hair_roots.iter().map(|r| r.vertex))
            .collect();
        let mut mapped = 0usize;
        for (segment, &[root, next]) in segments.iter().enumerate() {
            if ends.contains(&root) || !occupied.insert(root) {
                continue;
            }
            let origin = Vec3::from_array(rest_positions[root as usize]);
            let axis =
                (Vec3::from_array(rest_positions[next as usize]) - origin).normalize_or_zero();
            if axis == Vec3::ZERO {
                return Err("degenerate hair root segment".into());
            }
            let (bone, matrix) = bind_bones
                .iter()
                .min_by(|a, b| {
                    let da = (a.1.w_axis.truncate() - origin).length_squared();
                    let db = (b.1.w_axis.truncate() - origin).length_squared();
                    da.total_cmp(&db).then(a.0.cmp(b.0))
                })
                .ok_or("missing bind bones")?;
            let inverse = matrix.inverse();
            let offset = inverse.transform_point3(origin);
            let director = inverse.transform_vector3(axis).normalize_or_zero();
            if !offset.is_finite() || director == Vec3::ZERO || !director.is_finite() {
                return Err("invalid hair root inverse bind transform".into());
            }
            self.hair_roots.push(HairRoot {
                vertex: root,
                segment: segment as u32,
                bone: bone.clone(),
                offset: offset.to_array(),
                director: director.to_array(),
            });
            mapped += 1;
        }
        self.validate()?;
        Ok(mapped)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.target_entity == 0 {
            return Err("animation binding requires a target entity".into());
        }
        let mut vertices = BTreeSet::new();
        let mut segments = BTreeSet::new();
        for p in &self.pins {
            if !vertices.insert(p.vertex)
                || !p.blend.is_finite()
                || !(0.0..=1.0).contains(&p.blend)
                || p.influences.is_empty()
                || p.influences.len() > 4
                || p.influences.iter().any(|i| {
                    i.bone.trim().is_empty()
                        || !finite(i.offset)
                        || !i.weight.is_finite()
                        || i.weight <= 0.0
                })
                || !p
                    .influences
                    .iter()
                    .map(|i| i.weight)
                    .sum::<f32>()
                    .is_finite()
            {
                return Err("invalid or duplicate weighted bone pin".into());
            }
        }
        if self.capsules.len() > LEGACY_CAPSULE_SET_CAPACITY {
            return Err("animated capsule count exceeds legacy solver ABI; use scene colliders for larger rigs".into());
        }
        for c in &self.capsules {
            if c.bone.trim().is_empty()
                || !finite(c.start)
                || !finite(c.end)
                || !c.radius.is_finite()
                || c.radius <= 0.0
            {
                return Err("invalid bone capsule".into());
            }
        }
        for r in &self.hair_roots {
            if !vertices.insert(r.vertex)
                || !segments.insert(r.segment)
                || r.bone.trim().is_empty()
                || !finite(r.offset)
                || !finite(r.director)
                || Vec3::from_array(r.director).length_squared() < 1e-10
            {
                return Err("invalid or duplicate hair root".into());
            }
        }
        Ok(())
    }

    pub fn sample(
        &self,
        bones: &BTreeMap<String, Mat4>,
        vertices: usize,
    ) -> Result<AnimationSample, String> {
        self.validate()?;
        let bone = |name: &str| {
            bones
                .get(name)
                .copied()
                .filter(|m| m.is_finite())
                .ok_or_else(|| format!("missing/invalid animation bone {name}"))
        };
        let mut sample = AnimationSample::empty(vertices);
        for p in &self.pins {
            let mut target = Vec3::ZERO;
            let sum = p.influences.iter().map(|i| i.weight).sum::<f32>();
            for i in &p.influences {
                target +=
                    bone(&i.bone)?.transform_point3(Vec3::from_array(i.offset)) * (i.weight / sum);
            }
            sample.set_pin(p.vertex, target, p.blend)?;
        }
        for r in &self.hair_roots {
            let m = bone(&r.bone)?;
            sample.set_pin(
                r.vertex,
                m.transform_point3(Vec3::from_array(r.offset)),
                1.0,
            )?;
            let d = m
                .transform_vector3(Vec3::from_array(r.director))
                .normalize_or_zero();
            if !d.is_finite() || d == Vec3::ZERO {
                return Err("invalid transformed hair director".into());
            }
            sample.directors.insert(r.segment, d.to_array());
        }
        for c in &self.capsules {
            let m = bone(&c.bone)?;
            let a = m.transform_point3(Vec3::from_array(c.start));
            let b = m.transform_point3(Vec3::from_array(c.end));
            let scale = m
                .x_axis
                .truncate()
                .length()
                .max(m.y_axis.truncate().length())
                .max(m.z_axis.truncate().length());
            let radius = c.radius * scale;
            if !a.is_finite() || !b.is_finite() || !radius.is_finite() || radius <= 0.0 {
                return Err("invalid transformed bone capsule".into());
            }
            sample.capsules.push(Capsule {
                p0_r: a.extend(radius).to_array(),
                p1_pad: b.extend(0.0).to_array(),
                vel: [0.0; 4],
                angular: [0.0; 4],
            });
        }
        Ok(sample)
    }
}

/// Bind hair/rod roots to the closest actual skinned vertices in the
/// character bind pose. Both input position streams are in *character-local*
/// space. An explicit caller transform is required when the hair and actor
/// belong to different scene nodes. No hardcoded skeleton/vertex IDs.
pub fn auto_hair_roots_from_skin(
    segments: &[[u32; 2]],
    rod_vertices: &[[f32; 3]],
    skin_vertices: &[[f32; 3]],
    joints: &[[u32; 4]],
    weights: &[[f32; 4]],
    bone_names: &[String],
    inverse_binds: &[Mat4],
    max_distance: f32,
) -> Result<Vec<HairRoot>, String> {
    if segments.is_empty()
        || rod_vertices.is_empty()
        || skin_vertices.is_empty()
        || skin_vertices.len() != joints.len()
        || joints.len() != weights.len()
        || !max_distance.is_finite()
        || max_distance <= 0.0
    {
        return Err("invalid hair/skin root mapping inputs".into());
    }
    if rod_vertices
        .iter()
        .chain(skin_vertices)
        .any(|p| !finite(*p))
    {
        return Err("hair/skin positions must be finite".into());
    }
    let incoming: BTreeSet<u32> = segments.iter().map(|edge| edge[1]).collect();
    let mut result = Vec::new();
    let mut seen_roots = BTreeSet::new();
    for (segment, &[root, tip]) in segments.iter().enumerate() {
        let Some(&head) = rod_vertices.get(root as usize) else {
            return Err("hair segment root out of range".into());
        };
        let Some(&end) = rod_vertices.get(tip as usize) else {
            return Err("hair segment tip out of range".into());
        };
        if incoming.contains(&root) || !seen_roots.insert(root) {
            continue;
        }
        let delta = Vec3::from_array(end) - Vec3::from_array(head);
        if delta.length_squared() <= 1.0e-12 {
            return Err("hair root has a zero-length segment".into());
        }
        let (nearest, dist2) = skin_vertices
            .iter()
            .enumerate()
            .map(|(i, &p)| {
                (
                    i,
                    (Vec3::from_array(p) - Vec3::from_array(head)).length_squared(),
                )
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .ok_or("missing skinned vertices")?;
        if dist2 > max_distance * max_distance {
            return Err(format!("hair root {root} is outside skin binding distance"));
        }
        let mut dominant = None;
        for (&joint, &weight) in joints[nearest].iter().zip(&weights[nearest]) {
            if !weight.is_finite() || weight < 0.0 {
                return Err("invalid skin weights for hair binding".into());
            }
            if weight == 0.0 {
                continue;
            }
            let idx = joint as usize;
            if idx >= bone_names.len()
                || idx >= inverse_binds.len()
                || bone_names[idx].trim().is_empty()
                || !inverse_binds[idx].is_finite()
            {
                return Err("invalid skin joint for hair binding".into());
            }
            if dominant.is_none_or(|(_, w)| weight > w) {
                dominant = Some((idx, weight));
            }
        }
        let (bone, _) = dominant.ok_or("hair root has no weighted skin bone")?;
        let inverse = inverse_binds[bone];
        let offset = inverse.transform_point3(Vec3::from_array(head));
        let director = inverse.transform_vector3(delta).normalize_or_zero();
        if !offset.is_finite() || !director.is_finite() || director == Vec3::ZERO {
            return Err("hair root bind transform is singular".into());
        }
        result.push(HairRoot {
            vertex: root,
            segment: segment as u32,
            bone: bone_names[bone].clone(),
            offset: offset.to_array(),
            director: director.to_array(),
        });
    }
    if result.is_empty() {
        return Err("hair mesh has no root segments".into());
    }
    Ok(result)
}

/// Convert the four imported skin weights into named bind-local influences.
/// The caller supplies explicit simulation/render vertex correspondence.
pub fn skin_weight_pin(
    vertex: u32,
    rest: [f32; 3],
    joints: [u32; 4],
    weights: [f32; 4],
    names: &[String],
    inverse_binds: &[Mat4],
    blend: f32,
) -> Result<BonePin, String> {
    let mut influences = Vec::new();
    if !finite(rest) || !blend.is_finite() || !(0.0..=1.0).contains(&blend) {
        return Err("invalid skin pin position/blend".into());
    }
    for (joint, weight) in joints.into_iter().zip(weights) {
        if !weight.is_finite() || weight < 0.0 {
            return Err("invalid skin weight".into());
        }
        if weight == 0.0 {
            continue;
        }
        let bone = names
            .get(joint as usize)
            .ok_or("skin joint out of range")?
            .clone();
        let inverse = inverse_binds
            .get(joint as usize)
            .ok_or("inverse bind out of range")?;
        let offset = inverse.transform_point3(Vec3::from_array(rest)).to_array();
        if !finite(offset) || bone.trim().is_empty() {
            return Err("invalid inverse bind".into());
        }
        influences.push(BoneInfluence {
            bone,
            offset,
            weight,
        });
    }
    if influences.is_empty() || !influences.iter().map(|i| i.weight).sum::<f32>().is_finite() {
        return Err("skin pin has no valid weights".into());
    }
    Ok(BonePin {
        vertex,
        influences,
        blend,
    })
}

#[derive(Clone, Debug)]
pub struct AnimationSample {
    /// xyz = skin target, w = skin/cloth blend (1 = hard pin).
    pub targets: Vec<[f32; 4]>,
    pub capsules: Vec<Capsule>,
    pub directors: BTreeMap<u32, [f32; 3]>,
}
impl AnimationSample {
    pub fn empty(vertices: usize) -> Self {
        Self {
            targets: vec![[0.0; 4]; vertices],
            capsules: Vec::new(),
            directors: BTreeMap::new(),
        }
    }
    pub fn set_pin(&mut self, vertex: u32, position: Vec3, blend: f32) -> Result<(), String> {
        if !position.is_finite() || !blend.is_finite() || !(0.0..=1.0).contains(&blend) {
            return Err("invalid animation target".into());
        }
        let slot = self
            .targets
            .get_mut(vertex as usize)
            .ok_or("animation pin vertex out of range")?;
        if slot[3] > 0.0 {
            return Err("duplicate animation target".into());
        }
        *slot = position.extend(blend).to_array();
        Ok(())
    }

    /// Physically constrain a non-pinned vertex with a soft spring. Packed
    /// target.w in (1, 2) is a spring stiffness in (0, 1), whereas
    /// target.w in (0, 1) is *only* a render skin/cloth blend.
    /// Full stiffness is expressed as an ordinary hard pin (target.w = 1).
    pub fn set_soft_attachment(
        &mut self,
        vertex: u32,
        position: Vec3,
        stiffness: f32,
    ) -> Result<(), String> {
        if !position.is_finite() || !stiffness.is_finite() || !(0.0..=1.0).contains(&stiffness) {
            return Err("invalid soft attachment".into());
        }
        if self.targets.get(vertex as usize).is_none() {
            return Err("soft attachment vertex out of range".into());
        }
        if stiffness == 0.0 {
            return Ok(());
        }
        if stiffness == 1.0 {
            return self.set_pin(vertex, position, 1.0);
        }
        let slot = self
            .targets
            .get_mut(vertex as usize)
            .ok_or("soft attachment vertex out of range")?;
        if slot[3] != 0.0 {
            return Err("duplicate soft attachment target".into());
        }
        *slot = position.extend(1.0 + stiffness).to_array();
        Ok(())
    }

    /// Apply before allocating SimulationBuffers; retain original static pins.
    /// The solver's pin flag is separate from target activation.
    pub fn mark_hard_pins(&self, mesh: &mut PreparedMesh) -> Result<(), String> {
        if self.targets.len() != mesh.pinned.len() || mesh.positions.len() != mesh.pinned.len() {
            return Err("animation/physical mesh vertex mapping mismatch".into());
        }
        if self
            .directors
            .keys()
            .any(|&i| i as usize >= mesh.rod_segs.len())
        {
            return Err("animation hair segment out of range".into());
        }
        for (&segment, _) in &self.directors {
            let root = mesh.rod_segs[segment as usize][0] as usize;
            if self.targets.get(root).is_none_or(|target| target[3] != 1.0) {
                return Err("animated director must belong to a pinned root segment".into());
            }
        }
        for (flag, target) in mesh.pinned.iter_mut().zip(&self.targets) {
            if target[3] == 1.0 {
                *flag = 1.0;
            }
        }
        Ok(())
    }

    pub fn pin_buffer(&self) -> Vec<[f32; 4]> {
        self.targets
            .iter()
            .map(|&v| {
                if v[3] == 1.0 || v[3] > 1.0 {
                    v
                } else {
                    [0.0; 4]
                }
            })
            .collect()
    }
    /// Reference skin/cloth composition for a renderer or cage publisher.
    pub fn blend_position(&self, vertex: usize, simulated: Vec3) -> Option<Vec3> {
        let v = *self.targets.get(vertex)?;
        // A soft spring is solved physically, never applied a second time
        // as a visual skin blend.
        let blend = if v[3] > 1.0 { 0.0 } else { v[3] };
        Some(simulated.lerp(Vec3::new(v[0], v[1], v[2]), blend))
    }
    pub fn step_inputs(&self, mut options: StepOptions) -> (StepOptions, CapsuleSet) {
        let mut caps = CapsuleSet::default();
        for (dst, src) in caps.caps.iter_mut().zip(&self.capsules) {
            *dst = *src;
        }
        caps.count = self.capsules.len().min(caps.caps.len()) as u32;
        options.use_pin_targets = true;
        options.num_capsules = caps.count;
        (options, caps)
    }
}

/// Consecutive animation poses. A reset epoch prevents interpolating across
/// teleport, binding changes or Animator recreation.
/// Per-solver cursor, retained by its Play owner across render frames.
#[derive(Default, Debug)]
pub struct AnimationCursor {
    pub(crate) epoch: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct AnimationFrame {
    pub previous: AnimationSample,
    pub current: AnimationSample,
    pub seconds: f32,
    pub reset_epoch: u64,
}
/// Pack an angular velocity into spare Capsule ABI fields without changing
/// the 48-byte Tiny-NeDO legacy uniform layout. p1_pad.w stores speed and
/// vel.w holds two f16 octahedral axis coordinates as raw f32 bits.
fn encode_capsule_angular(omega: Vec3) -> (f32, f32) {
    let speed = omega.length();
    if !speed.is_finite() || speed <= 1e-8 {
        return (0., 0.);
    }
    let mut axis = omega / speed;
    axis /= axis.abs().x + axis.abs().y + axis.abs().z;
    if axis.z < 0. {
        let x = (1. - axis.y.abs()) * axis.x.signum();
        let y = (1. - axis.x.abs()) * axis.y.signum();
        axis.x = x;
        axis.y = y;
    }
    let packed = u32::from(half::f16::from_f32(axis.x).to_bits())
        | (u32::from(half::f16::from_f32(axis.y).to_bits()) << 16);
    (speed, f32::from_bits(packed))
}

impl AnimationFrame {
    pub fn next(
        previous: Option<&Self>,
        mut current: AnimationSample,
        seconds: f32,
        reset_epoch: u64,
    ) -> Self {
        let compatible = previous.filter(|p| {
            p.reset_epoch == reset_epoch
                && p.current.targets.len() == current.targets.len()
                && p.current.capsules.len() == current.capsules.len()
                && p.current.directors.keys().eq(current.directors.keys())
                && p.current
                    .targets
                    .iter()
                    .zip(&current.targets)
                    .all(|(a, b)| a[3] == b[3])
        });
        if let Some(old) = compatible.filter(|_| seconds.is_finite() && seconds > 0.0) {
            for (cap, prev) in current.capsules.iter_mut().zip(&old.current.capsules) {
                let xyz = |v: [f32; 4]| Vec3::new(v[0], v[1], v[2]);
                let velocity =
                    (xyz(cap.p0_r) + xyz(cap.p1_pad) - xyz(prev.p0_r) - xyz(prev.p1_pad))
                        * (0.5 / seconds);
                cap.vel = if velocity.is_finite() {
                    velocity.extend(0.0).to_array()
                } else {
                    [0.0; 4]
                };
                let before = xyz(prev.p1_pad) - xyz(prev.p0_r);
                let after = xyz(cap.p1_pad) - xyz(cap.p0_r);
                let axis0 = before.normalize_or_zero();
                let axis1 = after.normalize_or_zero();
                let cr = axis0.cross(axis1);
                let sine = cr.length();
                let angle = sine.atan2(axis0.dot(axis1).clamp(-1.0, 1.0));
                let omega = if sine > 1.0e-6 {
                    (cr / sine) * (angle / seconds)
                } else {
                    Vec3::ZERO
                };
                cap.angular = if omega.is_finite() {
                    omega.extend(0.0).to_array()
                } else {
                    [0.0; 4]
                };
            }
            Self {
                previous: old.current.clone(),
                current,
                seconds,
                reset_epoch,
            }
        } else {
            for cap in &mut current.capsules {
                cap.vel = [0.0; 4];
                cap.angular = [0.0; 4];
            }
            Self {
                previous: current.clone(),
                current,
                seconds: 0.0,
                reset_epoch,
            }
        }
    }
    /// Fixed tick end time on the same timeline as the frame clock.
    pub fn alpha_at(&self, time: f64, frame_end: f64) -> f32 {
        if self.seconds <= 0.0 || !time.is_finite() || !frame_end.is_finite() {
            return 1.0;
        }
        ((time - frame_end + f64::from(self.seconds)) / f64::from(self.seconds)).clamp(0.0, 1.0)
            as f32
    }
    pub fn sample(&self, alpha: f32) -> AnimationSample {
        let t = if alpha.is_finite() {
            alpha.clamp(0.0, 1.0)
        } else {
            1.0
        };
        let mut out = self.current.clone();
        let lerp = |a: [f32; 4], b: [f32; 4]| std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t);
        for ((target, a), b) in out
            .targets
            .iter_mut()
            .zip(&self.previous.targets)
            .zip(&self.current.targets)
        {
            *target = lerp(*a, *b);
        }
        for ((cap, a), b) in out
            .capsules
            .iter_mut()
            .zip(&self.previous.capsules)
            .zip(&self.current.capsules)
        {
            cap.p0_r = lerp(a.p0_r, b.p0_r);
            cap.p1_pad = lerp(a.p1_pad, b.p1_pad);
        }
        for (i, d) in &mut out.directors {
            let end = Vec3::from_array(*d);
            let dir = Vec3::from_array(self.previous.directors[i])
                .lerp(end, t)
                .normalize_or_zero();
            *d = if dir == Vec3::ZERO {
                end.to_array()
            } else {
                dir.to_array()
            };
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn weighted_pins_and_capsules_follow_pose_without_teleport_velocity() {
        let binding = AnimationBinding {
            target_entity: 7,
            pins: vec![BonePin {
                vertex: 0,
                blend: 1.0,
                influences: vec![
                    BoneInfluence {
                        bone: "a".into(),
                        offset: [0.; 3],
                        weight: 1.0,
                    },
                    BoneInfluence {
                        bone: "b".into(),
                        offset: [0.; 3],
                        weight: 3.0,
                    },
                ],
            }],
            capsules: vec![BoneCapsule {
                bone: "a".into(),
                start: [0.; 3],
                end: [0., 1., 0.],
                radius: 0.2,
            }],
            hair_roots: vec![],
        };
        let bones = |x| {
            BTreeMap::from([
                ("a".into(), Mat4::from_translation(Vec3::X * x)),
                ("b".into(), Mat4::from_translation(Vec3::X * (x + 4.0))),
            ])
        };
        let a = AnimationFrame::next(None, binding.sample(&bones(0.0), 2).unwrap(), 0.0, 0);
        let b = AnimationFrame::next(Some(&a), binding.sample(&bones(2.0), 2).unwrap(), 0.5, 0);
        assert_eq!(b.sample(0.5).targets[0], [4., 0., 0., 1.]);
        assert_eq!(b.alpha_at(0.75, 1.0), 0.5);
        assert_eq!(b.alpha_at(0.25, 1.0), 0.0);
        assert_eq!(b.current.capsules[0].vel[0], 4.0);
        let c = AnimationFrame::next(Some(&b), binding.sample(&bones(100.0), 2).unwrap(), 0.5, 1);
        assert_eq!(c.previous.targets, c.current.targets);
        assert_eq!(c.current.capsules[0].vel, [0.; 4]);
        assert!(binding.sample(&BTreeMap::new(), 2).is_err());
    }
    #[test]
    fn soft_attachment_is_physical_and_not_applied_in_visual_pass() {
        let mut sample = AnimationSample::empty(2);
        sample
            .set_soft_attachment(0, Vec3::new(3.0, 0.0, 0.0), 0.25)
            .unwrap();
        sample
            .set_soft_attachment(1, Vec3::new(2.0, 0.0, 0.0), 1.0)
            .unwrap();
        assert_eq!(sample.pin_buffer()[0][3], 1.25);
        assert_eq!(sample.pin_buffer()[1][3], 1.0);
        assert_eq!(sample.blend_position(0, Vec3::X), Some(Vec3::X));
        assert_eq!(sample.blend_position(1, Vec3::ZERO), Some(Vec3::X * 2.0));
        assert!(sample.set_soft_attachment(0, Vec3::ZERO, 0.5).is_err());
    }
    #[test]
    fn turning_capsule_has_angular_velocity_and_teleport_resets_it() {
        let mut a = AnimationSample::empty(1);
        a.capsules.push(Capsule {
            p0_r: [0.0, 0.0, 0.0, 0.2],
            p1_pad: [0.0, 1.0, 0.0, 0.0],
            ..Default::default()
        });
        let prior = AnimationFrame::next(None, a.clone(), 0.0, 3);
        a.capsules[0].p1_pad = [1.0, 0.0, 0.0, 0.0];
        let moving = AnimationFrame::next(Some(&prior), a.clone(), 1.0, 3);
        assert!((moving.current.capsules[0].angular[2] + std::f32::consts::FRAC_PI_2).abs() < 1e-4);
        assert_eq!(moving.current.capsules[0].vel[0], 0.5);
        let reset = AnimationFrame::next(Some(&moving), a, 1.0, 4);
        assert_eq!(reset.current.capsules[0].angular, [0.0; 4]);
    }
    #[test]
    fn hair_roots_auto_bind_to_dominant_skin_bone_without_hardcoded_ids() {
        let roots = auto_hair_roots_from_skin(
            &[[0, 1], [1, 2], [3, 4]],
            &[
                [0., 0., 0.],
                [0., 1., 0.],
                [0., 2., 0.],
                [2., 0., 0.],
                [2., 1., 0.],
            ],
            &[[0., 0., 0.], [2., 0., 0.]],
            &[[0, 1, 0, 0], [1, 0, 0, 0]],
            &[[0.8, 0.2, 0., 0.], [0.75, 0.25, 0., 0.]],
            &["spine".into(), "head".into()],
            &[Mat4::IDENTITY; 2],
            0.1,
        )
        .unwrap();
        assert_eq!(roots.len(), 2);
        assert_eq!(
            (roots[0].vertex, roots[0].segment, roots[0].bone.as_str()),
            (0, 0, "spine")
        );
        assert_eq!(
            (roots[1].vertex, roots[1].segment, roots[1].bone.as_str()),
            (3, 2, "head")
        );
        assert_eq!(roots[1].offset, [2., 0., 0.]);
        assert_eq!(roots[1].director, [0., 1., 0.]);
    }

    #[test]
    fn imported_weights_and_partial_blend() {
        let pin = skin_weight_pin(
            0,
            [1., 0., 0.],
            [0, 1, 0, 0],
            [0.25, 0.75, 0., 0.],
            &["a".into(), "b".into()],
            &[Mat4::IDENTITY; 2],
            0.5,
        )
        .unwrap();
        let b = AnimationBinding {
            target_entity: 1,
            pins: vec![pin],
            capsules: vec![],
            hair_roots: vec![],
        };
        let s = b
            .sample(
                &BTreeMap::from([
                    ("a".into(), Mat4::IDENTITY),
                    ("b".into(), Mat4::from_translation(Vec3::X * 4.)),
                ]),
                1,
            )
            .unwrap();
        assert_eq!(s.blend_position(0, Vec3::ZERO), Some(Vec3::X * 2.));
        assert_eq!(s.pin_buffer()[0], [0.; 4]);
    }
}
