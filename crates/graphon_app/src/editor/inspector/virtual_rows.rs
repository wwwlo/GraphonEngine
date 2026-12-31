//! Layout a slice of a mixed-height list in the *existing* Details scroll area.
//! The prefix table describes the full content; measured row strides replace estimates
//! (including wrapped labels, texture transforms and arrays). Only controls that can
//! be displayed, one neighbour on each side and a retained interaction owner are built.

use egui::{Id, Ui, UiBuilder};
use std::sync::Arc;

#[derive(Clone, Default)]
struct Geometry {
    signature: Option<Id>,
    style: Option<Arc<egui::Style>>,
    heights: Vec<f32>,
    offsets: Vec<f32>,
    // Widgets such as a modal texture picker are driven by their source field even if
    // it scrolls offscreen. Keep at most one extra row alive, not the intervening range.
    retained: Option<(usize, Id)>,
    owner: Option<Id>,
}

// A parent row may contain another virtual list (array elements). Bound the cache
// across inspectors/graphs and move, rather than clone, its geometry out of the Context.
#[derive(Clone, Default)]
struct RowCache(std::collections::VecDeque<(Id, Geometry)>);

impl RowCache {
    const LIMIT: usize = 64;
    fn take(&mut self, slot: Id) -> Geometry {
        self.0
            .iter()
            .position(|e| e.0 == slot)
            .and_then(|i| self.0.remove(i))
            .map(|(_, g)| g)
            .unwrap_or_default()
    }

    fn put(&mut self, slot: Id, g: Geometry) {
        if self.0.len() == Self::LIMIT {
            self.0.pop_front();
        }
        self.0.push_back((slot, g));
    }
}

impl Geometry {
    fn rebuild_offsets(&mut self, from: usize) {
        self.offsets.resize(self.heights.len() + 1, 0.);
        for i in from..self.heights.len() {
            self.offsets[i + 1] = self.offsets[i] + self.heights[i];
        }
    }
}

// Short lists cost less with the original immediate-mode layout and widget IDs.
// Keep the boundary constant so cached heights never depend on viewport clipping.
pub(super) const VIRTUALIZE_ABOVE: usize = 32;

pub(super) fn show(
    ui: &mut Ui,
    slot: &'static str,
    owner: Id,
    revision: u64,
    len: usize,
    units: impl Fn(usize) -> usize,
    key: impl Fn(usize) -> Id,
    mut paint: impl FnMut(&mut Ui, usize),
) {
    if len <= VIRTUALIZE_ABOVE {
        for i in 0..len {
            paint(ui, i);
        }
        return;
    }
    // One stable parent allocation regardless of scroll position. Explicit per-row
    // Ui IDs also stabilize *automatic* widget IDs, which push_id alone does not.
    let slot = ui.make_persistent_id(slot);
    let list = slot.with(owner);
    ui.scope_builder(UiBuilder::new().id(list), |ui| {
        let row = |ui: &mut Ui, i, paint: &mut dyn FnMut(&mut Ui, usize)| {
            ui.scope_builder(UiBuilder::new().id(list.with(key(i))), |ui| paint(ui, i))
                .response
        };
        let stride = ui
            .spacing()
            .interact_size
            .y
            .max(ui.text_style_height(&egui::TextStyle::Body))
            + ui.spacing().item_spacing.y;
        let signature = list.with((
            revision,
            len,
            ui.available_width().to_bits(),
            stride.to_bits(),
            ui.ctx().pixels_per_point().to_bits(),
            ui.spacing().item_spacing.x.to_bits(),
            ui.text_style_height(&egui::TextStyle::Small).to_bits(),
        ));
        let cache = Id::new("Details variable-height lists");
        let mut g = ui.data_mut(|d| d.get_temp_mut_or_default::<RowCache>(cache).take(list));
        let same_style = g
            .style
            .as_ref()
            .is_some_and(|s| Arc::ptr_eq(s, ui.style()) || s == ui.style());
        if g.signature != Some(signature) || !same_style {
            g.style = Some(Arc::clone(ui.style()));
            g.heights = (0..len)
                .map(|i| (stride * units(i).max(1) as f32).max(1.))
                .collect();
            g.rebuild_offsets(0);
            g.retained = g
                .retained
                .filter(|_| g.owner == Some(owner))
                .and_then(|(old, id)| {
                    if old < len && key(old) == id {
                        Some((old, id))
                    } else {
                        (0..len).find(|&i| key(i) == id).map(|i| (i, id))
                    }
                });
            g.signature = Some(signature);
            g.owner = Some(owner);
        }
        let start = ui.cursor().top();
        let clip = ui.clip_rect();
        let first = if start > clip.bottom() || start + g.offsets[len] < clip.top() {
            len
        } else {
            g.offsets
                .partition_point(|&y| y <= clip.top() - start)
                .saturating_sub(2)
                .min(len)
        };
        let pinned = g.retained.map(|r| r.0);
        let mut i = 0;
        let mut changed_from = len;
        let mut after = false;
        while i < len {
            let paint_visible = i >= first && !after;
            if !paint_visible && pinned != Some(i) {
                let mut next = if i < first { first } else { len };
                if let Some(p) = pinned.filter(|&p| p > i) {
                    next = next.min(p);
                }
                ui.add_space(g.offsets[next] - g.offsets[i]);
                i = next;
                continue;
            }
            let top = ui.cursor().top();
            if paint_visible && top > clip.bottom() {
                after = true;
            }
            let r = row(ui, i, &mut paint);
            let actual = (ui.cursor().top() - top).max(1.);
            if (actual - g.heights[i]).abs() > 0.1 {
                g.heights[i] = actual;
                changed_from = changed_from.min(i);
            }
            // Read position AND layer: a modal click must not retarget an underlying row.
            if (ui.input(|s| s.pointer.any_pressed()) && ui.rect_contains_pointer(r.rect))
                || ui
                    .memory(|m| m.focused())
                    .and_then(|id| ui.ctx().read_response(id))
                    .is_some_and(|f| {
                        f.layer_id == ui.layer_id() && r.rect.contains(f.rect.center())
                    })
            {
                g.retained = Some((i, key(i)));
            }
            i += 1;
        }
        if changed_from < len {
            g.rebuild_offsets(changed_from);
        }
        ui.data_mut(|d| d.get_temp_mut_or_default::<RowCache>(cache).put(list, g));
    });
}
#[cfg(test)]
#[path = "virtual_rows_tests.rs"]
mod tests;
