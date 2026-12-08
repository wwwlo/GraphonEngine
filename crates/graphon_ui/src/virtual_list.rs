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
    pub fn indices(self) -> Range<usize> { self.start..self.end }
    pub fn len(self) -> usize { self.end.saturating_sub(self.start) }
    pub fn is_empty(self) -> bool { self.start == self.end }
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
    if count == 0 { return [padding[0] + padding[2], padding[1] + padding[3]]; }
    let columns = columns.max(1);
    let used_columns = count.min(columns);
    let rows = count.div_ceil(columns);
    [
        padding[0] + padding[2] + used_columns as f32 * cell[0]
            + used_columns.saturating_sub(1) as f32 * spacing,
        padding[1] + padding[3] + rows as f32 * cell[1]
            + rows.saturating_sub(1) as f32 * spacing,
    ]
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
    if count == 0 || !viewport_height.is_finite() || viewport_height <= 0.0 {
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
    let first = ((top / pitch).floor() as usize).saturating_sub(overscan_rows).min(rows);
    // Includes an intersecting partial row; end is exclusive.
    let last = ((end / pitch).ceil() as usize)
        .saturating_add(overscan_rows).min(rows);
    UiVisibleRange {
        start: first.saturating_mul(columns).min(count),
        end: last.saturating_mul(columns).min(count),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ten_thousand_rows_only_require_a_small_window() {
        let v = visible_items(10_000, 1, 32.0, 0.0, 0.0, 16_000.0, 320.0, 2);
        assert!(v.start > 400);
        assert!(v.len() <= 15, "{v:?}");
        assert_eq!(collection_extent(10_000, 1, [200.0, 32.0], 0.0, [0.0; 4]),
            [200.0, 320_000.0]);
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
    fn padding_partial_rows_and_empty_state() {
        assert_eq!(visible_items(0, 3, 32.0, 0.0, 0.0, 0.0, 300.0, 2),
            UiVisibleRange::default());
        let v = visible_items(12, 3, 20.0, 0.0, 4.0, 0.0, 21.0, 0);
        assert_eq!(v, UiVisibleRange { start: 0, end: 3 });
        assert_eq!(collection_extent(7, 3, [40.0, 20.0], 4.0, [2.0; 4]),
            [132.0, 72.0]);
    }
}
