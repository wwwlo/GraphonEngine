//! GPU palette ABI: dense blocks remain matrix-only. A tagged block has a
//! numeric float header (joint count, matrix count, logical-to-physical map),
//! padded to a mat4, followed by only the retained skin matrices.
//! Numeric fields, rather than bitcasts, avoid subnormal/NaN payload handling.
//! Mesh JOINTS, weights and all serialized assets remain in skeleton space.
use super::{LocalTransform, Skeleton, MAX_JOINTS};
use glam::Mat4;

/// No animator owns this geometry (for example a painted skinned-mesh prop).
pub const SKIN_UNBOUND: u32 = u32::MAX;
const COMPACT: u32 = 1 << 31;
const MAX_EXACT_BASE: usize = (1 << 24) - 1;
const HEADER_WORDS: usize = 2;

pub fn skin_physical_base(tagged: u32) -> usize {
    (tagged & !COMPACT) as usize
}

/// Existing GPU object records carry the palette address in a numeric f32.
/// Dense base zero remains legal. Negative values encode compact addresses.
pub fn skin_gpu_base(tagged: u32) -> f32 {
    if tagged == SKIN_UNBOUND {
        // Extract reserves a shared identity prefix iff skinned scatter exists.
        // Even old raw shaders that do not know this ABI can read that prefix.
        return 0.0;
    }
    let base = skin_physical_base(tagged);
    if base > MAX_EXACT_BASE {
        // Never round an unrepresentable address into a neighbouring block.
        // The shader's bounds check rejects this sentinel before any read.
        return f32::MAX;
    }
    if tagged & COMPACT != 0 {
        -((base + 1) as f32)
    } else {
        base as f32
    }
}

fn metadata_slots(joints: usize) -> usize {
    (HEADER_WORDS + joints).div_ceil(16)
}

fn word(slice: &[Mat4], index: usize) -> f32 {
    slice[index / 16].col((index % 16) / 4)[index % 4]
}

fn exact_uint(value: f32, limit: usize) -> Option<usize> {
    (value.is_finite() && value >= 0.0 && value <= limit as f32 && value.fract() == 0.0)
        .then_some(value as usize)
}

/// Validated, borrowed view for CPU mirrors (RT, bounds and motion history).
#[derive(Clone, Copy, Debug)]
pub struct SkinPaletteView<'a> {
    block: &'a [Mat4],
    header: usize,
    joints: usize,
    exceptions: usize,
}

impl<'a> SkinPaletteView<'a> {
    pub fn new(palette: &'a [Mat4], tagged: u32, logical_count: usize) -> Option<Self> {
        if logical_count == 0 || logical_count > MAX_JOINTS {
            return None;
        }
        let base = skin_physical_base(tagged);
        if base > MAX_EXACT_BASE {
            return None;
        }
        let tail = palette.get(base..)?;
        if tagged & COMPACT == 0 {
            return Some(Self {
                block: tail.get(..logical_count)?,
                header: 0,
                joints: logical_count,
                exceptions: 0,
            });
        }
        let sizes = tail.first()?.x_axis;
        if sizes.x != logical_count as f32 {
            return None;
        }
        let active = exact_uint(sizes.y.abs(), logical_count)?;
        if active == 0 || active >= logical_count {
            return None;
        }
        let removed = logical_count - active;
        let exceptions = if sizes.y.is_sign_negative() {
            removed
        } else {
            0
        };
        let header = if exceptions != 0 {
            // Only permitted for weak cuts; bounds binary-search depth in the shader.
            if removed >= metadata_slots(logical_count) {
                return None;
            }
            metadata_slots(2 * removed)
        } else {
            metadata_slots(logical_count)
        };
        let block = tail.get(..header + active)?;
        if exceptions != 0 {
            let mut last = None;
            for k in 0..exceptions {
                let j = exact_uint(word(block, HEADER_WORDS + 2 * k), logical_count - 1)?;
                let dest = exact_uint(word(block, HEADER_WORDS + 2 * k + 1), active - 1)?;
                // A collapsed joint is never the root and must map to an earlier retained joint.
                if last.is_some_and(|prev| j <= prev) || j <= k || dest >= j - k {
                    return None;
                }
                last = Some(j);
            }
        } else {
            for j in 0..logical_count {
                exact_uint(word(block, HEADER_WORDS + j), active - 1)?;
            }
        }
        Some(Self {
            block,
            header,
            joints: logical_count,
            exceptions,
        })
    }

    pub fn joint_index(self, joint: usize) -> Option<usize> {
        (joint < self.joints).then(|| {
            if self.header == 0 {
                joint
            } else if self.exceptions > 0 {
                // Insertion rank is how many removed joints precede this one.
                let (mut lo, mut hi) = (0, self.exceptions);
                while lo < hi {
                    let mid = (lo + hi) / 2;
                    let hole = word(self.block, HEADER_WORDS + 2 * mid) as usize;
                    match hole.cmp(&joint) {
                        std::cmp::Ordering::Equal => {
                            return word(self.block, HEADER_WORDS + 2 * mid + 1) as usize
                        }
                        std::cmp::Ordering::Less => lo = mid + 1,
                        std::cmp::Ordering::Greater => hi = mid,
                    }
                }
                joint - lo
            } else {
                word(self.block, HEADER_WORDS + joint) as usize
            }
        })
    }

    pub fn matrix(self, joint: usize) -> Option<&'a Mat4> {
        self.active_matrices().get(self.joint_index(joint)?)
    }

    pub fn active_matrices(self) -> &'a [Mat4] {
        &self.block[self.header..]
    }
    pub fn metadata(self) -> &'a [Mat4] {
        &self.block[..self.header]
    }
    pub fn block(self) -> &'a [Mat4] {
        self.block
    }
}

/// Built on an LOD/rule/skeleton change, not per vertex or animation frame.
#[derive(Debug)]
pub(super) struct CompactSkinLayout {
    metadata: Vec<Mat4>,
    /// Original joint ID and optional compact parent, in topological order.
    retained: Vec<(usize, Option<usize>)>,
}

impl CompactSkinLayout {
    pub(super) fn new(skeleton: &Skeleton, collapsed: &[bool]) -> Option<Self> {
        let n = skeleton.num_joints();
        if n == 0 || n > MAX_JOINTS || collapsed.len() != n || skeleton.inverse_binds.len() != n {
            return None;
        }
        let active = collapsed.iter().filter(|&&c| !c).count();
        let header = metadata_slots(n);
        // Keep even the small break-even case compact, but never expand a
        // physical upload due to the sidecar (e.g. one deleted joint of 256).
        if active == 0 || active == n {
            return None;
        }
        let mut words = vec![0.0; header * 16];
        words[0] = n as f32;
        words[1] = active as f32;
        let mut retained = Vec::with_capacity(active);
        for (joint, (&parent, &cut)) in skeleton.parents.iter().zip(collapsed).enumerate() {
            if parent < -1 || parent >= joint as i32 {
                return None;
            }
            let parent = (parent >= 0).then_some(parent as usize);
            let parent_slot = parent.map(|p| words[HEADER_WORDS + p] as usize);
            let slot = if cut {
                parent_slot?
            } else {
                if parent.is_some_and(|p| collapsed[p]) {
                    return None;
                }
                let slot = retained.len();
                retained.push((joint, parent_slot));
                slot
            };
            words[HEADER_WORDS + joint] = slot as f32;
        }
        let removed = n - active;
        if removed < header {
            let mut sparse = vec![0.0; metadata_slots(2 * removed) * 16];
            sparse[0] = n as f32;
            sparse[1] = -(active as f32);
            for (k, (joint, _)) in collapsed
                .iter()
                .enumerate()
                .filter(|(_, c)| **c)
                .enumerate()
            {
                sparse[HEADER_WORDS + 2 * k] = joint as f32;
                sparse[HEADER_WORDS + 2 * k + 1] = words[HEADER_WORDS + joint];
            }
            words = sparse;
        }
        let metadata = words
            .chunks_exact(16)
            .map(|w| Mat4::from_cols_array(w.try_into().unwrap()))
            .collect();
        Some(Self { metadata, retained })
    }

    pub(super) fn append(
        &self,
        skeleton: &Skeleton,
        local: &[LocalTransform],
        out: &mut Vec<Mat4>,
    ) -> Option<u32> {
        let base = out.len();
        if base > MAX_EXACT_BASE
            || local.len() != skeleton.num_joints()
            || skeleton.inverse_binds.len() != local.len()
        {
            return None;
        }
        out.reserve(self.metadata.len() + self.retained.len());
        out.extend_from_slice(&self.metadata);
        let matrices = out.len();
        for &(joint, parent) in &self.retained {
            let l = local[joint];
            let local = Mat4::from_scale_rotation_translation(l.s, l.r, l.t);
            let model = parent.map_or(local, |p| out[matrices + p] * local);
            out.push(model);
        }
        // Model transforms are needed until every descendant is evaluated.
        for (matrix, &(joint, _)) in out[matrices..].iter_mut().zip(&self.retained) {
            *matrix *= skeleton.inverse_binds[joint];
        }
        Some(COMPACT | base as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{Quat, Vec3};

    fn rig(n: usize) -> Skeleton {
        let local = (0..n)
            .map(|j| LocalTransform {
                t: Vec3::new(0.01 * j as f32, 0.02, -0.07),
                r: Quat::from_rotation_x(j as f32 * 0.013),
                s: Vec3::ONE,
            })
            .collect::<Vec<_>>();
        let mut skeleton = Skeleton {
            name: "chain".into(),
            parents: (0..n as i32).map(|j| j - 1).collect(),
            names: (0..n).map(|j| format!("joint{j}")).collect(),
            rest_local: local,
            inverse_binds: vec![],
        };
        skeleton.inverse_binds = skeleton
            .model_pose(&skeleton.rest_local)
            .into_iter()
            .map(|m| m.inverse())
            .collect();
        skeleton
    }

    #[test]
    fn compact_skin_binding_matches_expanded_nonidentity_bind() {
        let skeleton = rig(69);
        let mut local = skeleton.rest_local.clone();
        local[3].r = Quat::from_rotation_z(0.49);
        local[10].t += Vec3::Z;
        let mut packed = vec![Mat4::ZERO; 7];
        for active in [39, 13, 69, 13] {
            let collapsed = (0..69).map(|j| j >= active).collect::<Vec<_>>();
            let mut reference = vec![];
            skeleton.append_masked_skin(&local, &collapsed, &mut reference);
            let start = packed.len();
            let base = if let Some(layout) = CompactSkinLayout::new(&skeleton, &collapsed) {
                layout.append(&skeleton, &local, &mut packed).unwrap()
            } else {
                skeleton.skin_matrices_append(&local, &mut packed);
                start as u32
            };
            let view = SkinPaletteView::new(&packed, base, 69).unwrap();
            assert_eq!(view.active_matrices().len(), active);
            assert_eq!(view.metadata().len(), if active < 69 { 5 } else { 0 });
            assert_eq!(skin_physical_base(base), start);
            assert_eq!(
                skin_gpu_base(base),
                if active < 69 {
                    -((start + 1) as f32)
                } else {
                    start as f32
                }
            );
            assert!(view.matrix(69).is_none());
            for (j, m) in reference.iter().enumerate() {
                assert_eq!(Some(m), view.matrix(j), "logical joint {j} at {active}");
            }
        }
        assert_eq!(&packed[..7], &[Mat4::ZERO; 7]);
    }

    #[test]
    fn compact_skin_binding_rejects_bad_headers_ranges_and_non_topological_parents() {
        let mut skeleton = rig(29);
        let collapsed = (0..29).map(|j| j >= 10).collect::<Vec<_>>();
        let layout = CompactSkinLayout::new(&skeleton, &collapsed).unwrap();
        let mut packed = vec![];
        let tagged = layout
            .append(&skeleton, &skeleton.rest_local, &mut packed)
            .unwrap();
        for (index, v) in [
            (0, 30.0),
            (1, 0.0),
            (1, f32::NAN),
            (1, 1.5),
            (4, 10.0),
            (4, -1.0),
            (4, f32::INFINITY),
        ] {
            let mut corrupt = packed.clone();
            let mut words = corrupt[0].to_cols_array();
            words[index] = v;
            corrupt[0] = Mat4::from_cols_array(&words);
            assert!(SkinPaletteView::new(&corrupt, tagged, 29).is_none());
        }
        assert!(SkinPaletteView::new(&packed[..packed.len() - 1], tagged, 29).is_none());
        assert!(SkinPaletteView::new(&packed, u32::MAX, 29).is_none());
        assert_eq!(skin_gpu_base(1 << 24), f32::MAX);
        assert_eq!(skin_gpu_base(COMPACT | (1 << 24)), f32::MAX);
        assert_eq!(skin_gpu_base(COMPACT | ((1 << 24) - 1)), -16_777_216.0);
        skeleton.parents[1] = 2;
        assert!(CompactSkinLayout::new(&skeleton, &collapsed).is_none());
    }

    #[test]
    fn compact_skin_sparse_exceptions_cover_every_weak_cut() {
        for n in [69, 256] {
            let mut skel = rig(n);
            // Branching star: excise non-adjacent joints, not just a trailing suffix.
            for parent in &mut skel.parents[1..] {
                *parent = 0;
            }
            for k in 1..metadata_slots(n) {
                let mask = (0..n).map(|j| j % 3 == 1 && j / 3 < k).collect::<Vec<_>>();
                let layout = CompactSkinLayout::new(&skel, &mask).unwrap();
                let mut out = vec![];
                let base = layout.append(&skel, &skel.rest_local, &mut out).unwrap();
                let view = SkinPaletteView::new(&out, base, n).unwrap();
                assert_eq!(view.active_matrices().len(), n - k);
                assert!(out.len() <= n);
                assert_eq!(view.metadata().len(), metadata_slots(2 * k));
                let mut oracle = vec![];
                skel.append_masked_skin(&skel.rest_local, &mask, &mut oracle);
                for (j, m) in oracle.iter().enumerate() {
                    assert_eq!(view.matrix(j), Some(m));
                }
                for (i, v) in [(2, 0.), (2, n as f32), (3, 1.), (3, f32::NAN), (1, -1.)] {
                    let mut bad = out.clone();
                    let mut w = bad[0].to_cols_array();
                    w[i] = v;
                    bad[0] = Mat4::from_cols_array(&w);
                    assert!(SkinPaletteView::new(&bad, base, n).is_none());
                }
                if k > 1 {
                    let mut bad = out.clone();
                    let mut w = bad[0].to_cols_array();
                    w[4] = w[2];
                    bad[0] = Mat4::from_cols_array(&w);
                    assert!(SkinPaletteView::new(&bad, base, n).is_none());
                }
            }
        }
    }

    #[test]
    fn compact_skin_crowd_upload_and_capacity() {
        // CPU-only packing benchmark; excludes animator evaluation, GPU execution and presentation.
        let skeleton = rig(69);
        let mut local = skeleton.rest_local.clone();
        local[5].r = Quat::from_rotation_y(0.57);
        let layouts: Vec<_> = [69, 39, 13]
            .into_iter()
            .map(|active| {
                let mask = (0..69).map(|j| j >= active).collect::<Vec<_>>();
                (CompactSkinLayout::new(&skeleton, &mask), mask)
            })
            .collect();
        for actors in [24usize, 100, 1000] {
            let mut expanded = vec![Mat4::IDENTITY; 0];
            let mut packed = vec![];
            let mut timings = [Vec::new(), Vec::new()];
            for trial in 0..10 {
                for compact in [trial % 2, 1 - trial % 2] {
                    let buf = if compact == 1 {
                        &mut packed
                    } else {
                        &mut expanded
                    };
                    buf.clear();
                    let begin = std::time::Instant::now();
                    for i in 0..actors {
                        let (layout, mask) = &layouts[i % 3];
                        if compact == 1 && layout.is_some() {
                            layout
                                .as_ref()
                                .unwrap()
                                .append(&skeleton, &local, buf)
                                .unwrap();
                        } else {
                            skeleton.append_masked_skin(&local, mask, buf);
                        }
                    }
                    std::hint::black_box(&buf);
                    if trial > 1 {
                        timings[compact].push(begin.elapsed().as_micros());
                    }
                }
            }
            let active: usize = (0..actors).map(|i| [69, 39, 13][i % 3]).sum();
            let meta = (0..actors).filter(|i| i % 3 != 0).count() * 5;
            assert_eq!(packed.len(), active + meta);
            assert!(packed.len() < expanded.len());
            for t in &mut timings {
                t.sort_unstable();
            }
            eprintln!(
                "actors={actors} active={active} metadata_slots={meta} one_buffer_bytes={} dense_bytes={} debug_pack_us_p50_dense={} compact={}",
                packed.len() * 64,
                expanded.len() * 64,
                timings[0][4],
                timings[1][4]
            );
        }
    }
}
