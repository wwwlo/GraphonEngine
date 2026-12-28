//! The pinned name and the scrolling metadata share a single logical asset row.
//! Only the visible name cell dispatches asset actions, with both hit regions merged.
use super::*;
use egui_table::{CellInfo, Column, HeaderCellInfo, HeaderRow, Table, TableDelegate, TableState};
use std::collections::BTreeMap;

const HEADINGS: [&str; 5] = ["Имя", "Тип", "Размер", "Изменён", "Путь"];
const HEADER_HEIGHT: f32 = 23.0;
const PATH_WIDTH: f32 = 300.0;

pub(super) fn show(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &PreviewStore,
) -> Option<egui::Response> {
    session.browser.rebuild_order();
    let bounds = ui.available_rect_before_wrap().intersect(ui.clip_rect());
    if bounds.width() < 2.0 || bounds.height() < HEADER_HEIGHT {
        return None;
    }
    let slots = session.browser.tile_slots.clone().unwrap_or_default();
    let entries = session.browser.listing.clone().unwrap_or_default();
    let name_width = (bounds.width() - COL_KIND - COL_SIZE - COL_MTIME - PATH_WIDTH)
        .max(170.0)
        .min(bounds.width() * 0.48);
    let widths = [
        name_width,
        COL_KIND,
        COL_SIZE,
        COL_MTIME.max(124.0),
        PATH_WIDTH,
    ];
    let mut table = Table::new()
        .id_salt("asset_details_table")
        .columns(widths.map(|w| Column::new(w).range(w..=w).resizable(false)))
        .headers([HeaderRow::new(HEADER_HEIGHT)])
        .num_sticky_cols(1)
        .num_rows(slots.len() as u64);

    // All widths are prescribed. The crate's default first-use sizing pass would
    // discard the entire editor frame for a measurement we never consume.
    if session.browser.scroll_to_selection && !ui.is_sizing_pass() {
        if let Some(index) = session
            .browser
            .order
            .iter()
            .position(|k| Some(k) == session.browser.selected.as_ref())
        {
            table = table.scroll_to_row(index as u64, Some(egui::Align::Center));
        }
        session.browser.scroll_to_selection = false;
    }
    let row_height = ROW_H + ui.spacing().item_spacing.y;
    let mut delegate = Details {
        world,
        session,
        previews,
        slots: &slots,
        entries: &entries,
        bounds,
        sticky_right: bounds.left() + name_width,
        row_height,
        bottom: bounds.top() + HEADER_HEIGHT,
        scrolled_half: false,
        scroll_drag_checked: false,
        metadata_hits: BTreeMap::new(),
    };
    let id = ui
        .scope(|ui| {
            let id = table.get_id(ui);
            ui.ctx().data_mut(|d| {
                d.get_persisted_mut_or_default::<TableState>(id);
            });
            ui.style_mut().scroll_animation = egui::style::ScrollAnimation::none();
            table.show(ui, &mut delegate);
            id
        })
        .inner;
    // Blank-space menus must not cover an asset, its header or a scrollbar.
    let mut empty = bounds.with_min_y(delegate.bottom);
    let scroll = ui.spacing().scroll;
    if widths.iter().sum::<f32>() > bounds.width() {
        empty.max.y -= scroll.bar_width + scroll.bar_inner_margin + scroll.bar_outer_margin;
    }
    empty
        .is_positive()
        .then(|| ui.interact(empty, id.with("blank"), Sense::click()))
}

struct Details<'a> {
    world: &'a mut World,
    session: &'a mut EditorSession,
    previews: &'a PreviewStore,
    slots: &'a [TileSlot],
    entries: &'a [AssetEntry],
    bounds: Rect,
    sticky_right: f32,
    row_height: f32,
    bottom: f32,
    scrolled_half: bool,
    scroll_drag_checked: bool,
    metadata_hits: BTreeMap<u64, egui::Response>,
}

impl TableDelegate for Details<'_> {
    fn default_row_height(&self) -> f32 {
        self.row_height
    }

    fn header_cell_ui(&mut self, ui: &mut egui::Ui, cell: &HeaderCellInfo) {
        if !ui.max_rect().intersect(ui.clip_rect()).is_positive() {
            return;
        }
        let col = cell.group_index;
        paint_text(ui, HEADINGS[col], 5.0, GHOST, 12.0);
    }

    fn row_ui(&mut self, ui: &mut egui::Ui, row: u64) {
        let clip = ui.clip_rect();
        self.scrolled_half = clip.left() >= self.sticky_right - 0.25;
        let rect = ui.max_rect().intersect(clip);
        if !rect.is_positive() {
            return;
        }
        self.bottom = self.bottom.max(rect.bottom());
        let Some(key) = self.session.browser.order.get(row as usize) else {
            return;
        };
        let row_id = egui::Id::new(("asset_details_row", ui.layer_id(), key));
        if self.scrolled_half {
            // Installed inside the actual ScrollArea, so scrollbars keep priority.
            let resp = ui.interact(rect, row_id.with("metadata"), Sense::click_and_drag());
            self.metadata_hits.insert(row, resp);
            if !self.scroll_drag_checked {
                self.scroll_drag_checked = true;
                asset_drag_autoscroll_in(ui, clip.with_min_x(self.bounds.left()));
            }
        }
        let selected = self.session.browser.selected.as_ref() == Some(key)
            || self.session.browser.selected_extra.contains(key);
        if selected {
            // One outline across both clipped panes, not a box around each
            // cell. Paint the background before the pinned name and metadata.
            let outer =
                ui.max_rect()
                    .with_min_x(self.bounds.left())
                    .with_max_x(if self.scrolled_half {
                        clip.right()
                    } else {
                        self.bounds.right()
                    });
            ui.painter().rect(
                outer,
                3.0,
                ACCENT.gamma_multiply(0.22),
                Stroke::new(1.2, ACCENT),
                StrokeKind::Inside,
            );
        } else if ui.rect_contains_pointer(rect) {
            ui.painter().rect_filled(rect, 0.0, TILE_BG_HOVER);
        }
    }

    fn cell_ui(&mut self, ui: &mut egui::Ui, cell: &CellInfo) {
        let col = cell.col_nr;
        // The crate conservatively includes a column touching a pane boundary.
        // Never paint or dispatch the name in the scrolling half as well.
        if (col == 0) == self.scrolled_half
            || !ui.max_rect().intersect(ui.clip_rect()).is_positive()
        {
            return;
        }
        let i = cell.row_nr as usize;
        let slot = &self.slots[i];
        if col == 0 {
            if let TileSlot::Mesh { rel, .. } = slot {
                self.session
                    .browser
                    .request_visible_mesh_names(ui.ctx(), rel);
            }
        }
        #[cfg(test)]
        {
            self.session.browser.viewport_probe.detail_cells += 1;
        }
        if col == 0 {
            let Some(key) = self.session.browser.order.get(i).cloned() else {
                return;
            };
            let id = egui::Id::new(("asset_details_row", ui.layer_id(), &key));
            let pinned = ui.interact(ui.max_rect(), id.with("name"), Sense::click_and_drag());
            let response = match self.metadata_hits.remove(&cell.row_nr) {
                Some(other) => pinned.union(other),
                None => pinned,
            };
            if response.clicked() {
                let (ctrl, shift) =
                    ui.input(|i| (i.modifiers.ctrl || i.modifiers.command, i.modifiers.shift));
                self.session.browser.click_select(&key, ctrl, shift);
            }
            #[cfg(test)]
            {
                self.session.browser.viewport_probe.tiles += 1;
            }
            match slot {
                TileSlot::Asset(index) => tiles::table_entry(
                    ui,
                    self.world,
                    self.session,
                    self.previews,
                    &self.entries[*index],
                    &response,
                ),
                TileSlot::Mesh {
                    rel,
                    label,
                    lod_head,
                    ..
                } => {
                    paint_name(ui, AssetKind::Mesh, label);
                    let response = response.on_hover_text(&key);
                    tiles::mesh_tile_actions(
                        ui,
                        self.world,
                        self.session,
                        &key,
                        label,
                        rel,
                        &response,
                    );
                    if let Some((group, count)) = lod_head {
                        // LOD disclosure belongs to the pinned name, not the scrollable row.
                        let name = response.with_new_rect(ui.max_rect());
                        tiles::lod_collapse_arrow(ui, self.session, group, *count, &name);
                    }
                }
            }
        } else {
            let (kind, size, modified, path) = match slot {
                TileSlot::Asset(index) => {
                    let e = &self.entries[*index];
                    (e.kind, e.size, e.modified, e.rel.as_str())
                }
                TileSlot::Mesh { rel, meta, .. } => (AssetKind::Mesh, meta.0, meta.1, rel.as_ref()),
            };
            let owned: String;
            let text = match col {
                1 => kind_name(kind),
                2 if kind == AssetKind::Folder => "",
                2 => {
                    owned = size_string(size);
                    &owned
                }
                3 => {
                    owned = mtime_text(modified);
                    &owned
                }
                4 => path,
                _ => return,
            };
            paint_text(ui, text, 5.0, TEXT, 11.5);
        }
    }
}

pub(super) fn paint_name(ui: &egui::Ui, kind: AssetKind, name: &str) {
    let rect = ui.max_rect();
    paint_kind_small(
        ui.painter(),
        Rect::from_center_size(
            egui::pos2(rect.left() + 12.0, rect.center().y),
            vec2(16.0, 16.0),
        ),
        kind,
    );
    paint_text(ui, name, 25.0, TEXT, 12.5);
}

fn paint_text(ui: &egui::Ui, text: &str, inset: f32, color: Color32, size: f32) {
    if text.is_empty() {
        return;
    }
    let rect = ui.max_rect();
    let mut job = egui::text::LayoutJob::simple_singleline(
        text.to_owned(),
        FontId::proportional(size),
        color,
    );
    job.wrap.max_width = (rect.width() - inset - 3.0).max(0.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = ui.painter().layout_job(job);
    let pos = egui::pos2(rect.left() + inset, rect.center().y - galley.size().y * 0.5);
    ui.painter().galley(pos, galley, color);
}
