//! Bounds for optional direct draws. Geometry too costly or not proven safe stays GPU indirect.
//! A disabled GPU bank still incurs fixed-function vertex/index fetch before the rejecting shader.
pub(super) const MAX_SPECULATIVE_INDICES: u64 = 131_072;

pub(super) fn fixed_index_range(
    first: u32,
    count: u32,
    instances: u32,
    index_count: u32,
    index_bytes: u64,
    required_vertex_bytes: Option<u64>,
    vertex_bytes: u64,
) -> bool {
    instances == 1
        && count != 0
        && count.is_multiple_of(3)
        && first.checked_add(count).is_some_and(|end| {
            end <= index_count && u64::from(end) * size_of::<u32>() as u64 <= index_bytes
        })
        && required_vertex_bytes.is_some_and(|need| need > 0 && need <= vertex_bytes)
}

pub(super) fn within_geometry_budget(total_indices: u64, layers: u32) -> bool {
    // Each index may be speculatively fetched once per Hybrid rank. Overflow Sorted uses
    // exact original pipelines and GPU-indirect geometry, never speculative direct draws.
    total_indices
        .checked_mul(u64::from(layers))
        .is_some_and(|n| n <= MAX_SPECULATIVE_INDICES)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fast_mesh_requires_valid_static_index_and_vertex_bounds_and_single_instance() {
        let ok = |first, count, instances, indices, ib, need, vb| {
            fixed_index_range(first, count, instances, indices, ib, need, vb)
        };
        assert!(ok(3, 6, 1, 9, 36, Some(7 * 64), 7 * 64));
        assert!(!ok(3, 6, 2, 9, 36, Some(7 * 64), 7 * 64));
        assert!(!ok(3, 6, 0, 9, 36, Some(7 * 64), 7 * 64));
        assert!(!ok(u32::MAX - 2, 6, 1, u32::MAX, u64::MAX, Some(64), 64));
        assert!(!ok(3, 6, 1, 8, 36, Some(448), 448));
        assert!(!ok(3, 6, 1, 9, 35, Some(448), 448));
        assert!(!ok(3, 6, 1, 9, 36, None, 448));
        assert!(!ok(3, 6, 1, 9, 36, Some(449), 448));
        assert!(!ok(3, 5, 1, 9, 36, Some(448), 448));
    }
    #[test]
    fn all_ranks_count_towards_the_speculative_vertex_budget() {
        assert!(within_geometry_budget(MAX_SPECULATIVE_INDICES / 8, 8));
        assert!(!within_geometry_budget(MAX_SPECULATIVE_INDICES / 8 + 1, 8));
        assert!(within_geometry_budget(MAX_SPECULATIVE_INDICES / 4, 4));
        assert!(!within_geometry_budget(u64::MAX, 4));
    }
}
