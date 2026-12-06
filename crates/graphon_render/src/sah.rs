//! Binned object SAH shared by CPU triangle BLAS and instance TLAS.
//! Object partitioning never duplicates a primitive; leaf capacity and
//! traversal depth are independent of centroid degeneracy.
use glam::Vec3;

const BINS: usize = 16;
const MAX_DEPTH: u32 = 30;

#[derive(Clone, Copy)]
struct Bin {
    lo: Vec3,
    hi: Vec3,
    count: usize,
}

impl Bin {
    const EMPTY: Self = Self {
        lo: Vec3::splat(f32::INFINITY),
        hi: Vec3::splat(f32::NEG_INFINITY),
        count: 0,
    };

    fn merge(self, other: Self) -> Self {
        Self {
            lo: self.lo.min(other.lo),
            hi: self.hi.max(other.hi),
            count: self.count + other.count,
        }
    }

    fn cost(self) -> f64 {
        if self.count == 0 {
            return 0.0;
        }
        let e = (self.hi.as_dvec3() - self.lo.as_dvec3()).max(glam::DVec3::ZERO);
        2.0 * (e.x * e.y + e.y * e.z + e.z * e.x) * self.count as f64
    }
}

fn bin_index(value: f32, lo: f32, hi: f32) -> usize {
    let fraction = (f64::from(value) - f64::from(lo)) / (f64::from(hi) - f64::from(lo));
    ((fraction * BINS as f64) as usize).min(BINS - 1)
}

/// Return (axis, left count). At depth d each child must fit the remaining
/// leaf capacity under the shader's 30-level traversal contract. A median
/// split handles all coincident centroids and non-finite SAH costs.
pub(crate) fn partition<T>(
    items: &mut [T],
    bounds: impl Fn(&T) -> (Vec3, Vec3),
    centroid: impl Fn(&T) -> Vec3,
    depth: u32,
    leaf_capacity: usize,
    use_sah: bool,
) -> (usize, usize) {
    debug_assert!(items.len() > leaf_capacity && leaf_capacity > 0);
    let mut lo = Vec3::splat(f32::INFINITY);
    let mut hi = Vec3::splat(f32::NEG_INFINITY);
    for item in items.iter() {
        let c = centroid(item);
        lo = lo.min(c);
        hi = hi.max(c);
    }
    let span = hi.as_dvec3() - lo.as_dvec3();
    let axis = if span.x >= span.y && span.x >= span.z {
        0
    } else if span.y >= span.z {
        1
    } else {
        2
    };
    let max_child = leaf_capacity.saturating_mul(1usize << MAX_DEPTH.saturating_sub(depth + 1));
    let mut best = None;
    let mut best_cost = f64::INFINITY;
    if use_sah && items.len() > 2 {
        for a in 0..3 {
            if !span[a].is_finite() || span[a] <= 0.0 {
                continue;
            }
            let mut bins = [Bin::EMPTY; BINS];
            for item in items.iter() {
                let (min, max) = bounds(item);
                let b = bin_index(centroid(item)[a], lo[a], hi[a]);
                bins[b] = bins[b].merge(Bin {
                    lo: min,
                    hi: max,
                    count: 1,
                });
            }
            let mut suffix = [Bin::EMPTY; BINS];
            suffix[BINS - 1] = bins[BINS - 1];
            for b in (0..BINS - 1).rev() {
                suffix[b] = bins[b].merge(suffix[b + 1]);
            }
            let mut left = Bin::EMPTY;
            for b in 0..BINS - 1 {
                left = left.merge(bins[b]);
                let right = suffix[b + 1];
                if left.count == 0
                    || right.count == 0
                    || left.count > max_child
                    || right.count > max_child
                {
                    continue;
                }
                let cost = left.cost() + right.cost();
                if cost < best_cost {
                    best_cost = cost;
                    best = Some((a, b, left.count));
                }
            }
        }
    }
    if let Some((a, split_bin, expected)) = best {
        let mut mid = 0;
        for i in 0..items.len() {
            if bin_index(centroid(&items[i])[a], lo[a], hi[a]) <= split_bin {
                items.swap(mid, i);
                mid += 1;
            }
        }
        debug_assert_eq!(mid, expected);
        return (a, mid);
    }
    let mid = items.len() / 2;
    items.select_nth_unstable_by(mid, |a, b| centroid(a)[axis].total_cmp(&centroid(b)[axis]));
    (axis, mid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sah_partition_separates_outlier_cluster() {
        let mut values: Vec<_> = (0..31).map(|i| i as f32 * 0.01).collect();
        values.push(100.0);
        let (axis, mid) = partition(
            &mut values,
            |x| (Vec3::new(*x, 0.0, 0.0), Vec3::new(*x + 0.01, 1.0, 1.0)),
            |x| Vec3::new(*x, 0.5, 0.5),
            0,
            4,
            true,
        );
        assert_eq!((axis, mid), (0, 31));
        assert_eq!(values[mid], 100.0);
    }

    #[test]
    fn sah_partition_depth_and_degeneracy() {
        let mut values = [0u32; 8];
        let (_, mid) = partition(
            &mut values,
            |_| (Vec3::ZERO, Vec3::ONE),
            |_| Vec3::ZERO,
            29,
            4,
            true,
        );
        assert_eq!(mid, 4);
    }
}
