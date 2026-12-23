//! Small, relocatable exact-triangle BVHs per occupied owner/tile. Heap links
//! allow the GPU to store the complete near-first deferred stack in one u32.
use super::{cook::push_refs, geometry::vertices, Words};
use glam::Vec3;
const LEAF: usize = 6;
const LINEAR_LIMIT: usize = 8;
const MAX_FACES: usize = 65_536;
#[derive(Clone, Copy)]
pub(super) struct Range {
    pub refs: usize,
    pub nodes: usize,
    pub count: usize,
}
#[derive(Clone, Copy)]
struct Face {
    id: u32,
    lo: Vec3,
    hi: Vec3,
    center: Vec3,
}
fn build(faces: &mut [Face], first: usize, slot: usize, nodes: &mut [[[f32; 4]; 2]]) {
    let (mut lo, mut hi) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
    let (mut a, mut b) = (lo, hi);
    for f in faces.iter() {
        lo = lo.min(f.lo);
        hi = hi.max(f.hi);
        a = a.min(f.center);
        b = b.max(f.center);
    }
    let pad = (1. + lo.abs().max(hi.abs()).max_element()) * 4. * f32::EPSILON;
    let leaf = faces.len() <= LEAF;
    nodes[slot] = [
        (lo - pad)
            .extend(if leaf { first as f32 } else { 0. })
            .to_array(),
        (hi + pad)
            .extend(if leaf { faces.len() as f32 } else { 0. })
            .to_array(),
    ];
    if !leaf {
        let d = b - a;
        let axis = if d.x >= d.y && d.x >= d.z {
            0
        } else if d.y >= d.z {
            1
        } else {
            2
        };
        let m = faces.len() / 2;
        faces.select_nth_unstable_by(m, |u, v| {
            u.center[axis]
                .total_cmp(&v.center[axis])
                .then(u.id.cmp(&v.id))
        });
        let (l, r) = faces.split_at_mut(m);
        build(l, first, 2 * slot + 1, nodes);
        build(r, first + m, 2 * slot + 2, nodes);
    }
}
pub(super) fn pack(words: &mut Words, ids: &[u32], cap: usize) -> Result<Range, String> {
    if ids.len() > MAX_FACES {
        return Err("terrain tile exceeds bounded exact refinement".into());
    }
    let nn = if ids.len() <= LINEAR_LIMIT {
        0
    } else {
        2 * ids.len().div_ceil(LEAF).next_power_of_two() - 1
    };
    if words.len() + 2 * nn + ids.len().div_ceil(4) > cap {
        return Err("terrain micro BVH exceeds memory budget".into());
    }
    let nodes = words.len();
    let refs = if nn == 0 {
        push_refs(words, ids.iter().copied())
    } else {
        let mut faces: Vec<_> = ids
            .iter()
            .map(|&id| {
                let [a, b, c] = vertices(words, id as usize);
                let lo = a.min(b).min(c);
                let hi = a.max(b).max(c);
                Face {
                    id,
                    lo,
                    hi,
                    center: (a + b + c) / 3.,
                }
            })
            .collect();
        let mut tree = vec![[[0.; 4]; 2]; nn];
        build(&mut faces, 0, 0, &mut tree);
        for n in tree {
            words.extend(n);
        }
        push_refs(words, faces.iter().map(|f| f.id))
    };
    Ok(Range {
        refs,
        nodes,
        count: nn,
    })
}
