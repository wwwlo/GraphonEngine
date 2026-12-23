//! Sparse storage is strictly an acceleration structure for terrain. Zero is unknown,
//! not "empty". Every nonzero descriptor is guarded by the normal world tag+epoch.
use super::{BRICKS, LEVELS, SLOTS};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const ATLAS_PAGES: u32 = 8 * 8 * 16;
pub(super) const ATLAS_EXTENT: [u32; 3] = [64, 64, 128];
pub const SPARSE_FIELD_BYTES: u64 = LEVELS as u64 * ATLAS_PAGES as u64 * 8 * 8 * 8 * 2;
const EMPTY_PAGE: u32 = 0x80000000;
const EMPTY_PARENT: u32 = 0x80000001;

/// Conservative, per-cell union of all owned, padded triangle-core bounds. Ownership,
/// clipping and padding originate in TerrainField::bake; never use a render mesh OBB.
#[derive(Clone, Default)]
pub(super) struct TerrainBounds {
    cells: BTreeMap<[i32; 2], [[f32; 3]; 2]>,
}
impl TerrainBounds {
    pub fn include(&mut self, cell: [i32; 2], lo: [f32; 3], hi: [f32; 3]) {
        let v = self.cells.entry(cell).or_insert([lo, hi]);
        for k in 0..3 {
            v[0][k] = v[0][k].min(lo[k]);
            v[1][k] = v[1][k].max(hi[k]);
        }
    }

    /// The entire CLOSED box, expanded by the band, must be disjoint before it is
    /// eligible. AABB false positives merely request voxels. Calculations use f64 and
    /// an outward world-scale margin; inclusive grid bounds include both seam owners.
    fn empty(&self, cell_width: f32, band: f32, lo: [i32; 3], width: i32) -> bool {
        let pad = band as f64
            + (1. + lo.iter().map(|x| x.unsigned_abs()).max().unwrap_or(0) as f64 + width as f64)
                * 2.0e-6;
        let l = lo.map(|x| x as f64 - pad);
        let h = lo.map(|x| (x + width) as f64 + pad);
        // Unusual assets can have submillimetre source tiles. Bound CPU work and
        // reject unrepresentable ranges rather than falsely certifying a truncated scan.
        if !(cell_width > 0.) || !cell_width.is_finite() {
            return false;
        }
        let coord = |x: f64| (x / f64::from(cell_width)).floor();
        for a in [0, 2] {
            if coord(l[a]) < f64::from(i32::MIN + 2)
                || coord(h[a]) > f64::from(i32::MAX - 2)
                || coord(h[a]) - coord(l[a]) > 60.
            {
                return false;
            }
        }
        let tile = |x: f64| coord(x) as i32;
        // Include one extra ring for the finite padding on TerrainTile bounds.
        for z in tile(l[2]) - 1..=tile(h[2]) + 1 {
            for x in tile(l[0]) - 1..=tile(h[0]) + 1 {
                if let Some(b) = self.cells.get(&[x, z]) {
                    if (0..3).all(|a| f64::from(b[1][a]) >= l[a] && f64::from(b[0][a]) <= h[a]) {
                        return false;
                    }
                }
            }
        }
        true
    }
    pub fn classify(&self, cell_width: f32, band: f32, job: [i32; 4]) -> Option<u32> {
        let w = 2i32 << job[3];
        let brick = [job[0], job[1], job[2]];
        let parent_lo = brick.map(|n| (n & !1) * w);
        if self.empty(cell_width, band, parent_lo, 2 * w) {
            return Some(EMPTY_PARENT);
        }
        if self.empty(cell_width, band, brick.map(|n| n * w), w) {
            return Some(EMPTY_PAGE);
        }
        None
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SparseStats {
    pub atlas_pages: u32,
    pub empty_pages: u32,
    pub empty_parents: u32,
    pub overflow_pages: u32,
    pub voxel_jobs: u32,
    pub skipped_jobs: u32,
}
pub(super) struct Atlas {
    free: [Vec<u32>; LEVELS],
    descriptors: Vec<Option<u32>>,
    counts: SparseStats,
    overflow: [BTreeSet<usize>; LEVELS],
}
impl Default for Atlas {
    fn default() -> Self {
        Self::with_capacity(ATLAS_PAGES)
    }
}
impl Atlas {
    fn with_capacity(cap: u32) -> Self {
        Self {
            free: std::array::from_fn(|_| (0..cap).rev().collect()),
            descriptors: vec![None; SLOTS],
            counts: SparseStats::default(),
            overflow: Default::default(),
        }
    }
    fn count(&mut self, d: u32) -> &mut u32 {
        match d {
            0 => &mut self.counts.overflow_pages,
            EMPTY_PAGE => &mut self.counts.empty_pages,
            EMPTY_PARENT => &mut self.counts.empty_parents,
            _ => &mut self.counts.atlas_pages,
        }
    }
    /// Called only when the old world page was invalidated; never evict a valid page
    /// in-place. The GPU invalidation is ordered before the next write to a reused slot.
    pub fn invalidate(&mut self, i: usize) {
        if let Some(old) = self.descriptors[i].take() {
            if old == 0 {
                self.overflow[i / BRICKS.pow(3) as usize].remove(&i);
            }
            if old > 0 && old < EMPTY_PAGE {
                self.free[i / BRICKS.pow(3) as usize].push(old - 1);
            }
            *self.count(old) -= 1;
        }
    }
    pub fn assign(&mut self, i: usize, level: usize, empty: Option<u32>) -> u32 {
        self.invalidate(i);
        let d = empty.unwrap_or_else(|| self.free[level].pop().map_or(0, |p| p + 1));
        if d == 0 {
            self.overflow[level].insert(i);
        }
        self.descriptors[i] = Some(d);
        *self.count(d) += 1;
        d
    }
    pub fn texture_origin(d: u32) -> Option<[u32; 3]> {
        (d > 0 && d <= ATLAS_PAGES).then(|| {
            let i = d - 1;
            [(i & 7) * 8, ((i >> 3) & 7) * 8, (i >> 6) * 8]
        })
    }
    pub fn stats(&self) -> SparseStats {
        self.counts
    }
    pub fn can_retry(&self) -> bool {
        (0..LEVELS).any(|l| !self.free[l].is_empty() && !self.overflow[l].is_empty())
    }
    /// At most one eligible logical page per free physical slot. Never scan all
    /// overflowed pages or continuously resubmit failed reservations in steady state.
    pub fn retries(&self, limit: usize) -> Vec<usize> {
        (0..LEVELS)
            .flat_map(|l| self.overflow[l].iter().take(self.free[l].len()).copied())
            .take(limit)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn closed_cells_negative_seams_and_parent_are_conservative() {
        let mut b = TerrainBounds::default();
        b.include([-1, 0], [-16.01, -0.01, -0.01], [0.01, 0.01, 16.01]);
        assert_eq!(b.classify(16., 2., [0, 0, 0, 0]), None);
        assert_eq!(b.classify(16., 2., [0, 1, 0, 0]), None);
        assert_eq!(b.classify(16., 2., [-1, 3, 0, 0]), Some(EMPTY_PARENT));
        assert_eq!(b.classify(16., 2., [-1, -3, 0, 0]), Some(EMPTY_PARENT));
        // Our page does not intersect the padded geometry, but its sibling does.
        b.include([0, 0], [0., 4.1, 0.], [16., 4.2, 16.]);
        assert_eq!(b.classify(16., 1., [0, 3, 0, 0]), Some(EMPTY_PAGE));
    }
    #[test]
    fn allocation_overflow_is_unknown_no_alias_and_release_is_local() {
        let mut a = Atlas::with_capacity(1);
        assert_eq!(a.assign(0, 0, None), 1);
        assert_eq!(a.assign(1, 0, None), 0);
        assert_eq!(a.assign(4096, 1, None), 1); // separate physical texture
        assert_eq!(a.assign(2, 0, Some(EMPTY_PARENT)), EMPTY_PARENT);
        assert_eq!(a.stats().atlas_pages, 2);
        assert_eq!(a.stats().overflow_pages, 1);
        assert!(!a.can_retry());
        a.invalidate(0);
        assert!(a.can_retry());
        assert_eq!(a.retries(1), [1]);
        assert_eq!(a.assign(1, 0, None), 1);
        assert_eq!(a.stats().overflow_pages, 0);
        assert!(Atlas::texture_origin(EMPTY_PAGE).is_none());
        assert_eq!(Atlas::texture_origin(ATLAS_PAGES), Some([56, 56, 120]));
    }
}
