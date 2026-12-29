//! Optional finite-segment certificates for a median subtree. The tail is part
//! of the node-index space but unreachable via child links. Terrain fields,
//! materials, and triangle acceleration data keep their existing relative ABI.
use super::{Aabb, LEAF_SIZE};

const BINS: usize = 8;
const ROWS: usize = 28;
const MAX_EXACT_PAIRS: usize = 1 << 24;
const LEAF_MAGIC: f32 = 70219.;
const GENERIC_MAGIC: f32 = 70220.;
const SPHERE_PREFIX_MAGIC: f32 = 70221.;
const MEMBER_MAGIC: f32 = 70222.;

fn table_count(count: usize, width: usize) -> usize {
    if count <= width {
        return usize::from(count > LEAF_SIZE);
    }
    let left = count / 2;
    table_count(left, width) + table_count(count - left, width)
}

pub(super) fn append(nodes: &mut Vec<[f32; 4]>, bounds: &[Aabb], width: usize, spheres: usize) {
    debug_assert!(matches!(width, 16 | 32));
    let Some(extra) = table_count(bounds.len(), width).checked_mul(ROWS) else {
        return;
    };
    // Both pair pointers and the enclosing scene's advertised node count must
    // be exact numeric f32 integers. Failure leaves the original tree intact.
    if extra == 0
        || nodes.len().saturating_add(extra) > 2 * MAX_EXACT_PAIRS
        || nodes.try_reserve_exact(extra).is_err()
    {
        return;
    }
    append_subtree(nodes, bounds, 0, bounds.len(), width, spheres);
}

fn append_subtree(
    nodes: &mut Vec<[f32; 4]>,
    bounds: &[Aabb],
    root: usize,
    count: usize,
    width: usize,
    spheres: usize,
) {
    if count > width {
        // Child IDs are integer parts even with split-axis near-first hints.
        let left = nodes[2 * root][3] as usize;
        let right = nodes[2 * root + 1][3] as usize;
        let mid = count / 2;
        append_subtree(nodes, bounds, left, mid, width, spheres);
        append_subtree(nodes, bounds, right, count - mid, width, spheres);
    } else if count > LEAF_SIZE {
        append_table(nodes, bounds, root, count, spheres);
    }
}

fn bin(value: f32, min: f32, max: f32, outward: f64) -> usize {
    let min = f64::from(min);
    let norm = (f64::from(value) - min) / (f64::from(max) - min);
    ((norm * BINS as f64 + outward).floor() as usize).min(BINS - 1)
}

fn append_table(
    nodes: &mut Vec<[f32; 4]>,
    bounds: &[Aabb],
    root: usize,
    count: usize,
    spheres: usize,
) {
    let base = nodes.len();
    // Reserve the same length even for a malformed group's bounds; partial
    // updates must not move immutable fields merely because validity changed.
    nodes.resize(base + ROWS, [0.; 4]);
    let lo = nodes[root * 2];
    let hi = nodes[root * 2 + 1];
    let safe = |x: f32| x.abs() < 1e14;
    if !(0..3).all(|a| safe(lo[a]) && safe(hi[a]) && lo[a] <= hi[a]) {
        return;
    }
    let mut ids = [0usize; 32];
    let mut members = [(0usize, 0usize, 0usize); 8];
    let (mut pair, mut lane, mut leaves) = (root, 0, 0);
    while lane < count {
        if nodes[pair * 2][3] >= 0. {
            pair += 1;
            continue;
        }
        let num = nodes[pair * 2 + 1][3] as usize;
        debug_assert!((1..=4).contains(&num) && lane + num <= count && leaves < 8);
        members[leaves] = (pair, lane, num);
        for i in 0..num {
            ids[lane + i] = nodes[pair * 2 + 2][i] as usize;
        }
        leaves += 1;
        lane += num;
        pair += 2;
    }
    let end = pair;
    // Starts/ends describe each primitive's minimum/maximum occupied bin.
    // Prefix/suffix accumulation below makes a segment test six word loads.
    let mut masks = [[[0u32; 2]; BINS]; 3];
    for (lane, &id) in ids[..count].iter().enumerate() {
        let b = bounds[id];
        for a in 0..3 {
            if !(lo[a] <= b.min[a] && b.min[a] <= b.max[a] && b.max[a] <= hi[a]) {
                return; // unordered/nonfinite: every leaf in this group stays unfiltered
            }
            let (start, end) = if lo[a] == hi[a] {
                (0, BINS - 1)
            } else {
                // Include neighbors at bin planes; the shader independently
                // expands its segment against f32 endpoint/quantization error.
                (
                    bin(b.min[a], lo[a], hi[a], -2e-5),
                    bin(b.max[a], lo[a], hi[a], 2e-5),
                )
            };
            masks[a][start][0] |= 1 << lane;
            masks[a][end][1] |= 1 << lane;
        }
    }
    let trusted = ids[..count].iter().any(|&id| id < spheres);
    nodes[base] = [
        lo[0],
        lo[1],
        lo[2],
        if trusted {
            SPHERE_PREFIX_MAGIC
        } else {
            GENERIC_MAGIC
        },
    ];
    nodes[base + 1] = [hi[0], hi[1], hi[2], count as f32];
    for (a, cells) in masks.iter_mut().enumerate() {
        for i in 1..BINS {
            cells[i][0] |= cells[i - 1][0];
            cells[BINS - 1 - i][1] |= cells[BINS - i][1];
        }
        for (i, &[start, end]) in cells.iter().enumerate() {
            nodes[base + 2 + a * BINS + i] = [
                (start & 65535) as f32,
                (start >> 16) as f32,
                (end & 65535) as f32,
                (end >> 16) as f32,
            ];
        }
    }
    nodes[base + 26] = [root as f32, end as f32, count as f32, MEMBER_MAGIC];
    let mut witnesses = [0u32; 4];
    for (ordinal, &(pair, first, n)) in members[..leaves].iter().enumerate() {
        debug_assert!(pair - root < 32 && first < 32);
        let witness = (pair - root) | (first << 5) | ((n - 1) << 10);
        witnesses[ordinal / 2] |= (witness as u32) << (12 * (ordinal % 2));
        nodes[pair * 2 + 3] = [
            -((base / 2 + 1) as f32),
            first as f32,
            (count + ordinal * 64) as f32,
            LEAF_MAGIC,
        ];
    }
    nodes[base + 27] = witnesses.map(|v| v as f32);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bvh::{build_proxy, build_proxy_with_sphere_prefix, ProxyBvhOptions};

    fn fixture(n: usize) -> Vec<Aabb> {
        (0..n)
            .map(|id| {
                let x = (id * 19 % 137) as f32 * 0.125;
                let y = ((id * 31 % 19) as f32 - 7.) * 101.;
                Aabb {
                    min: [x, y, -3.],
                    max: [x + 0.05, y + 11., -3.],
                }
            })
            .collect()
    }

    fn grouped(width: u8) -> ProxyBvhOptions {
        ProxyBvhOptions {
            segment_masks: true,
            segment_group: width,
            ..Default::default()
        }
    }

    fn read_word(row: [f32; 4], pair: usize) -> u32 {
        row[2 * pair] as u32 | ((row[2 * pair + 1] as u32) << 16)
    }

    #[test]
    fn subtree_cut_keeps_links_covers_every_lane_and_bins_never_drop_overlaps() {
        use std::collections::BTreeMap;
        for width in [16, 32] {
            // Includes uneven subtrees, groups with partial leaves, and bit 31.
            for n in (1..=97).chain([257]) {
                let boxes = fixture(n);
                let off = build_proxy(&boxes, Default::default()).nodes;
                let on = build_proxy_with_sphere_prefix(&boxes, grouped(width), n).nodes;
                let tails = table_count(n, width.into());
                assert_eq!(on.len(), off.len() + ROWS * tails);
                let mut covers = BTreeMap::<usize, u32>::new();
                let mut i = 0;
                while i < off.len() {
                    assert_eq!(&on[i..i + 2], &off[i..i + 2]);
                    if off[i][3] >= 0. {
                        i += 2;
                        continue;
                    }
                    assert_eq!(on[i + 2], off[i + 2]); // actual IDs, ordering, and winner unchanged
                    if tails == 0 {
                        assert_eq!(on[i + 3], off[i + 3]);
                        i += 4;
                        continue;
                    }
                    let [p, first, packed, magic] = on[i + 3];
                    assert_eq!(magic, LEAF_MAGIC);
                    let base = ((-p) as usize - 1) * 2;
                    let count = (packed as usize) & 63;
                    let ordinal = (packed as usize) >> 6;
                    assert!(base >= off.len() && ordinal < 8 && count <= width as usize);
                    assert_eq!(on[base][3], SPHERE_PREFIX_MAGIC);
                    let [root, end, size, footer] = on[base + 26];
                    assert_eq!((size as usize, footer), (count, MEMBER_MAGIC));
                    assert!((root as usize..end as usize).contains(&(i / 2)));
                    let witness =
                        ((on[base + 27][ordinal / 2] as usize) >> (12 * (ordinal % 2))) & 4095;
                    let leaf_count = on[i + 1][3] as usize;
                    assert_eq!(
                        witness,
                        i / 2 - root as usize | (first as usize) << 5 | (leaf_count - 1) << 10
                    );
                    for lane in 0..leaf_count {
                        let b = boxes[on[i + 2][lane] as usize];
                        let bit = 1u32 << (first as usize + lane);
                        let coverage = covers.entry(base).or_default();
                        assert_eq!(*coverage & bit, 0);
                        *coverage |= bit;
                        for a in 0..3 {
                            let min = on[base][a] as f64;
                            let size = (on[base + 1][a] as f64 - min) / 8.;
                            for k in 0..8 {
                                let row = on[base + 2 + a * 8 + k];
                                let from = min + k as f64 * size;
                                let to = min + (k + 1) as f64 * size;
                                if f64::from(b.min[a]) <= to && f64::from(b.max[a]) >= from {
                                    assert_ne!(read_word(row, 0) & read_word(row, 1) & bit, 0);
                                }
                            }
                        }
                    }
                    i += 4;
                }
                assert_eq!(covers.len(), tails);
                for (base, mask) in covers {
                    assert_eq!(mask, u32::MAX >> (32 - on[base + 1][3] as usize));
                }
            }
        }
    }

    #[test]
    fn untrusted_sources_invalid_bounds_and_unsupported_walks_fail_open() {
        let boxes = fixture(32);
        let generic = build_proxy(&boxes, grouped(32)).nodes;
        let off = build_proxy(&boxes, Default::default()).nodes;
        assert_eq!(generic[off.len()][3], GENERIC_MAGIC);
        let mut bad = boxes.clone();
        bad[3].max[2] = f32::NAN;
        let invalid = build_proxy_with_sphere_prefix(&bad, grouped(32), 32).nodes;
        assert_eq!(invalid.len(), generic.len());
        assert_eq!(invalid[off.len()..], [[0.; 4]; ROWS]);
        for base in [
            ProxyBvhOptions {
                threaded: true,
                ..Default::default()
            },
            ProxyBvhOptions {
                sah: true,
                ..Default::default()
            },
        ] {
            let unsupported = ProxyBvhOptions {
                segment_masks: true,
                segment_group: 32,
                ..base
            };
            assert_eq!(
                build_proxy(&boxes, base).nodes,
                build_proxy(&boxes, unsupported).nodes
            );
        }
    }
}
