//! Arithmetic viewport window for fixed-height ListView and GridView.
//! No per-item iteration, allocations, GPU resources or ECS dependencies.
use std::ops::Range;

/// Half-open indices into the authoritative observable collection.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UiVisibleRange {
    pub start: usize,
    pub end: usize,
}

impl UiVisibleRange {
    pub fn indices(self) -> Range<usize> {
        self.start..self.end
    }
    pub fn len(self) -> usize {
        self.end.saturating_sub(self.start)
    }
    pub fn is_empty(self) -> bool {
        self.start == self.end
    }
}

/// Full extent includes non-materialized items so scrollbar thumb and wheel
/// limits describe the complete collection, not the current widget pool.
pub fn collection_extent(
    count: usize,
    columns: usize,
    cell: [f32; 2],
    spacing: f32,
    padding: [f32; 4],
) -> [f32; 2] {
    if !cell.iter().all(|value| value.is_finite())
        || !padding.iter().all(|value| value.is_finite())
        || !spacing.is_finite()
    {
        return [0.0; 2];
    }
    let extent = if count == 0 {
        [padding[0] + padding[2], padding[1] + padding[3]]
    } else {
        let columns = columns.max(1);
        let used_columns = count.min(columns);
        let rows = count.div_ceil(columns);
        [
            padding[0]
                + padding[2]
                + used_columns as f32 * cell[0]
                + used_columns.saturating_sub(1) as f32 * spacing,
            padding[1]
                + padding[3]
                + rows as f32 * cell[1]
                + rows.saturating_sub(1) as f32 * spacing,
        ]
    };
    if extent
        .iter()
        .all(|value| value.is_finite() && *value >= 0.0)
    {
        extent
    } else {
        [0.0; 2]
    }
}

/// Visible rows with configurable overscan; both ends are clamped to count.
/// A finite, positive cell pitch is validated by UiItemPresenter.
pub fn visible_items(
    count: usize,
    columns: usize,
    row_height: f32,
    spacing: f32,
    top_padding: f32,
    scroll_y: f32,
    viewport_height: f32,
    overscan_rows: usize,
) -> UiVisibleRange {
    if count == 0
        || !row_height.is_finite()
        || row_height <= 0.0
        || !spacing.is_finite()
        || !top_padding.is_finite()
        || !scroll_y.is_finite()
        || !viewport_height.is_finite()
        || viewport_height <= 0.0
    {
        return UiVisibleRange::default();
    }
    let columns = columns.max(1);
    let rows = count.div_ceil(columns);
    let pitch = row_height + spacing;
    if !pitch.is_finite() || pitch <= 0.0 {
        return UiVisibleRange::default();
    }
    let top = (scroll_y.max(0.0) - top_padding).max(0.0);
    let end = (scroll_y.max(0.0) + viewport_height - top_padding).max(0.0);
    let first = ((top / pitch).floor() as usize)
        .saturating_sub(overscan_rows)
        .min(rows);
    // Includes an intersecting partial row; end is exclusive.
    let last = ((end / pitch).ceil() as usize)
        .saturating_add(overscan_rows)
        .min(rows);
    UiVisibleRange {
        start: first.saturating_mul(columns).min(count),
        end: last.saturating_mul(columns).min(count),
    }
}

/// Enumerate only cells intersecting the two-dimensional viewport plus
/// overscan on both axes. Important when a GridView declares many columns:
/// materializing all columns of every visible row is not virtualization.
pub fn visible_grid_indices(
    count: usize,
    columns: usize,
    cell: [f32; 2],
    spacing: f32,
    padding: [f32; 4],
    scroll: [f32; 2],
    viewport: [f32; 2],
    overscan: usize,
) -> Vec<usize> {
    if count == 0
        || !viewport[0].is_finite()
        || viewport[0] <= 0.0
        || !viewport[1].is_finite()
        || viewport[1] <= 0.0
        || !cell.iter().all(|v| v.is_finite())
        || cell.iter().any(|v| *v <= 0.0)
        || !padding.iter().all(|v| v.is_finite())
        || !scroll.iter().all(|v| v.is_finite())
        || !spacing.is_finite()
        || cell[0] + spacing <= 0.0
        || cell[1] + spacing <= 0.0
    {
        return Vec::new();
    }
    let columns = columns.max(1);
    let rows = visible_items(
        count,
        columns,
        cell[1],
        spacing,
        padding[1],
        scroll[1],
        viewport[1],
        overscan,
    );
    let pitch = cell[0] + spacing;
    let x = (scroll[0].max(0.0) - padding[0]).max(0.0);
    let x_end = (scroll[0].max(0.0) + viewport[0] - padding[0]).max(0.0);
    let first_col = ((x / pitch).floor() as usize)
        .saturating_sub(overscan)
        .min(columns);
    let end_col = ((x_end / pitch).ceil() as usize)
        .saturating_add(overscan)
        .min(columns);
    let mut result = Vec::new();
    for row in rows.start / columns..rows.end.div_ceil(columns) {
        for col in first_col..end_col {
            let index = row.saturating_mul(columns).saturating_add(col);
            if index < count {
                result.push(index);
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ten_thousand_rows_only_require_a_small_window() {
        let v = visible_items(10_000, 1, 32.0, 0.0, 0.0, 16_000.0, 320.0, 2);
        assert!(v.start > 400);
        assert!(v.len() <= 15, "{v:?}");
        assert_eq!(
            collection_extent(10_000, 1, [200.0, 32.0], 0.0, [0.0; 4]),
            [200.0, 320_000.0]
        );
    }

    #[test]
    fn grid_ranges_align_to_full_rows_and_do_not_overrun_last_row() {
        let v = visible_items(10_001, 4, 48.0, 2.0, 8.0, 500.0, 100.0, 1);
        assert_eq!(v.start % 4, 0);
        assert_eq!(v.end % 4, 0);
        assert!(v.len() <= 20);
        let last = visible_items(10_001, 4, 48.0, 2.0, 8.0, 124_900.0, 100.0, 2);
        assert_eq!(last.end, 10_001);
        assert!(last.len() > 0 && last.len() <= 24);
    }

    #[test]
    fn runtime_scroll_extent_is_never_serialized() {
        let mut scroll = crate::ScrollView::default();
        scroll.scroll_y = 120.0;
        scroll.virtual_content = [200.0, 320_000.0];
        let serialized = serde_yaml_ng::to_string(&scroll).unwrap();
        assert!(!serialized.contains("virtual_content"));
        let deserialized: crate::ScrollView = serde_yaml_ng::from_str(&serialized).unwrap();
        assert_eq!(deserialized.scroll_y, 120.0);
        assert_eq!(deserialized.virtual_content, [0.0, 0.0]);
    }

    #[test]
    fn grid_virtualizes_columns_as_well_as_rows() {
        let visible = visible_grid_indices(
            10_000,
            1_000,
            [40.0, 40.0],
            0.0,
            [0.0; 4],
            [20_000.0, 160.0],
            [120.0, 90.0],
            1,
        );
        assert!(!visible.is_empty());
        assert!(
            visible.len() <= 30,
            "expected a small rectangle: {visible:?}"
        );
        assert!(visible
            .iter()
            .all(|index| index % 1_000 >= 499 && index % 1_000 <= 504));
        assert!(visible
            .iter()
            .all(|index| index / 1_000 >= 3 && index / 1_000 <= 7));
    }

    #[test]
    fn padding_partial_rows_and_empty_state() {
        assert_eq!(
            visible_items(0, 3, 32.0, 0.0, 0.0, 0.0, 300.0, 2),
            UiVisibleRange::default()
        );
        let v = visible_items(12, 3, 20.0, 0.0, 4.0, 0.0, 21.0, 0);
        assert_eq!(v, UiVisibleRange { start: 0, end: 3 });
        assert_eq!(
            collection_extent(7, 3, [40.0, 20.0], 4.0, [2.0; 4]),
            [132.0, 72.0]
        );
    }
    #[test]
    fn rejects_non_finite_viewport_parameters_without_materializing_items() {
        for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(
                collection_extent(10_000, 100, [24.0, invalid], 0.0, [0.0; 4]),
                [0.0; 2]
            );
            assert_eq!(
                collection_extent(10_000, 100, [24.0; 2], invalid, [0.0; 4]),
                [0.0; 2]
            );
            assert!(visible_items(10_000, 1, 24.0, 0.0, 0.0, invalid, 240.0, 2).is_empty());
            assert!(visible_items(10_000, 1, 24.0, 0.0, invalid, 0.0, 240.0, 2).is_empty());
            assert!(visible_items(10_000, 1, invalid, 0.0, 0.0, 0.0, 240.0, 2).is_empty());
            assert!(visible_grid_indices(
                10_000,
                100,
                [24.0, 24.0],
                0.0,
                [0.0; 4],
                [invalid, 0.0],
                [240.0, 240.0],
                2,
            )
            .is_empty());
            assert!(visible_grid_indices(
                10_000,
                100,
                [24.0, 24.0],
                invalid,
                [0.0; 4],
                [0.0; 2],
                [240.0; 2],
                2,
            )
            .is_empty());
        }
        assert!(visible_items(100, 1, 0.0, 10.0, 0.0, 0.0, 100.0, 1).is_empty());
        assert!(visible_items(100, 1, -10.0, 20.0, 0.0, 0.0, 100.0, 1).is_empty());
        assert!(
            visible_grid_indices(
                100,
                10,
                [0.0, 20.0],
                4.0,
                [0.0; 4],
                [0.0; 2],
                [100.0; 2],
                1,
            )
            .is_empty()
        );
        assert_eq!(
            collection_extent(usize::MAX, 1, [f32::MAX; 2], 0.0, [0.0; 4]),
            [0.0; 2],
            "overflowing extents must not poison ScrollView geometry"
        );
    }

    #[test]
    fn virtualized_windows_remain_bounded_at_collection_edges() {
        let start = visible_items(100_000, 1, 20.0, 0.0, 0.0, 0.0, 100.0, 2);
        assert_eq!(start, UiVisibleRange { start: 0, end: 7 });
        let end = visible_items(100_000, 1, 20.0, 0.0, 0.0, 1_999_900.0, 100.0, 2);
        assert_eq!(end.end, 100_000);
        assert!(end.len() <= 9);
        let grid = visible_grid_indices(
            100_000,
            1_000,
            [20.0; 2],
            0.0,
            [0.0; 4],
            [19_900.0, 1_900.0],
            [80.0; 2],
            1,
        );
        assert!(!grid.is_empty());
        assert!(
            grid.len() <= 42,
            "2D virtualization exceeded budget: {}",
            grid.len()
        );
        assert!(grid.iter().all(|&index| index < 100_000));
    }
}
