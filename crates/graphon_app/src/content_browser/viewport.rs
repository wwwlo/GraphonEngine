//! Flatten membership on invalidation, not on paint. Keep the complete logical
//! order for Shift ranges even though only viewport cells own egui widgets.
use super::*;

pub(super) enum TileSlot {
    Asset(usize),
    Mesh {
        label: String,
        rel: Arc<str>,
        meta: (u64, Option<std::time::SystemTime>),
        lod_head: Option<(String, usize)>,
    },
}

#[derive(Clone, Debug)]
pub(super) enum TreeRow {
    Root,
    Builtin,
    Favorites,
    Search(usize),
    Favorite(usize),
    Directory { index: usize, depth: usize },
}

#[derive(Default)]
struct LodGroup {
    head: bool,
    reduced_levels: bool,
    count: usize,
}

impl Browser {
    pub(super) fn rebuild_order(&mut self) {
        if self.tile_slots.is_some() {
            return;
        }
        let mut slots = Vec::new();
        let mut order = Vec::new();
        if self.search.trim().is_empty() && matches!(self.cwd.as_str(), BUILTIN_REL | SPAWN_REL) {
            for (key, label) in [("plane", "Плоскость"), ("cube", "Куб"), ("sphere", "Сфера")]
            {
                slots.push(TileSlot::Mesh {
                    label: label.to_owned(),
                    rel: Arc::from(""),
                    meta: (0, None),
                    lod_head: None,
                });
                order.push(key.to_owned());
            }
        }
        if !self.search.trim().is_empty() || self.cwd != BUILTIN_REL {
            // Access the real cached listing without cloning it. mesh_names can
            // populate its own cache at this boundary, never while scrolling.
            let entries = self.listing.clone().unwrap_or_default();
            for (index, entry) in entries.iter().enumerate() {
                if entry.kind == AssetKind::Mesh {
                    self.append_mesh_slots(entry, &mut slots, &mut order);
                } else {
                    order.push(entry.rel.clone());
                    slots.push(TileSlot::Asset(index));
                }
            }
        }
        self.order = order;
        self.tile_slots = Some(Arc::new(slots));
    }

    fn append_mesh_slots(
        &mut self,
        e: &AssetEntry,
        slots: &mut Vec<TileSlot>,
        order: &mut Vec<String>,
    ) {
        let rel: Arc<str> = Arc::from(e.rel.as_str());
        let meta = (e.size, e.modified);
        let names = self.mesh_names(&rel);
        if names.is_empty() {
            order.push(format!("file:{rel}"));
            slots.push(TileSlot::Mesh {
                rel,
                label: e.name.clone(),
                meta,
                lod_head: None,
            });
            return;
        }
        let mut groups = HashMap::<String, LodGroup>::new();
        for name in &names {
            if let Some((base, level)) = crate::world::parse_lod_suffix(name) {
                let info = groups.entry(base).or_default();
                info.head |= level == 0;
                info.reduced_levels |= level != 0;
                info.count += 1;
            }
        }
        for label in names {
            let mut lod_head = None;
            if let Some((base, level)) = crate::world::parse_lod_suffix(&label) {
                let info = &groups[&base];
                if info.head && info.reduced_levels {
                    let group = format!("{rel}#{base}");
                    if level == 0 {
                        lod_head = Some((group, info.count));
                    } else if !self.lod_expanded.contains(&group) {
                        continue;
                    }
                }
            }
            order.push(format!("file:{rel}#{label}"));
            slots.push(TileSlot::Mesh {
                rel: rel.clone(),
                label,
                meta,
                lod_head,
            });
        }
    }

    pub(super) fn rebuild_tree_order(&mut self) {
        let mut rows = vec![TreeRow::Root, TreeRow::Builtin, TreeRow::Favorites];
        rows.extend((0..self.settings.saved_searches.len()).map(TreeRow::Search));
        rows.extend((0..self.settings.favorite_folders.len()).map(TreeRow::Favorite));
        let dirs: HashSet<_> = self.tree_dirs.iter().map(String::as_str).collect();
        let mut seen = HashSet::new();
        let mut order = Vec::new();
        for favorite in &self.settings.favorite_folders {
            if dirs.contains(favorite.as_str()) && seen.insert(favorite.as_str()) {
                order.push(favorite.clone());
            }
        }
        // walk_dirs visits directories in preorder. Only expanded parents pass
        // their depth on to their children; no recursion or quadratic scans.
        let mut child_depth = HashMap::from([("", 0usize)]);
        for (index, dir) in self.tree_dirs.iter().enumerate() {
            let Some(&depth) = child_depth.get(parent_of(dir)) else {
                continue;
            };
            rows.push(TreeRow::Directory { index, depth });
            if seen.insert(dir.as_str()) {
                order.push(dir.clone());
            }
            if self.expanded.contains(dir) {
                child_depth.insert(dir, depth + 1);
            }
        }
        self.tree_order = order;
        self.tree_rows = Some(Arc::new(rows));
    }
}

// Points, not physical pixels. Derive rows and columns anew for every clip
// width (docking, DPI, view mode); membership does not depend on the viewport.
struct Cells {
    start: Pos2,
    size: Vec2,
    step: Vec2,
    columns: usize,
    rows: usize,
}

impl Cells {
    fn new(ui: &egui::Ui, count: usize, size: Vec2) -> Self {
        let step = (size + ui.spacing().item_spacing).max(Vec2::splat(1.0));
        let cols = ((ui.available_width() + ui.spacing().item_spacing.x) / step.x)
            .floor()
            .max(1.0) as usize;
        let columns = cols.min(count.max(1));
        Self {
            start: ui.cursor().min,
            size,
            step,
            columns,
            rows: count.div_ceil(columns),
        }
    }
    fn rect(&self, index: usize) -> Rect {
        let x = (index % self.columns) as f32 * self.step.x;
        let y = (index / self.columns) as f32 * self.step.y;
        Rect::from_min_size(self.start + vec2(x, y), self.size)
    }
    fn visible(&self, clip: Rect, count: usize) -> std::ops::Range<usize> {
        if !clip.is_positive() || clip.bottom() <= self.start.y {
            return 0..0;
        }
        // Exclude the gap between rows. Even a single extra row can enqueue
        // expensive thumbnail jobs while the actual tiles are still hidden.
        let first = (((clip.top() - self.start.y - self.size.y) / self.step.y).floor() + 1.).max(0.)
            as usize;
        let end = ((clip.bottom() - self.start.y) / self.step.y).ceil() as usize;
        let first = first.min(self.rows);
        let end = end.min(self.rows);
        (first * self.columns).min(count)..(end * self.columns).min(count)
    }
    fn reserve(&self, ui: &mut egui::Ui) {
        if self.rows != 0 {
            let height = (self.rows - 1) as f32 * self.step.y + self.size.y;
            ui.allocate_space(vec2(0.0, height));
        }
    }
}

pub(super) fn grid_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &PreviewStore,
) {
    #[cfg(test)]
    if session.browser.viewport_probe.full_layout {
        // Historical full layout, test-only A/B control. Both arms share the same
        // directory inventory, world, data, panel, inputs and preview cache.
        let entries = session
            .browser
            .listing
            .as_deref()
            .unwrap_or_default()
            .to_vec();
        let cwd = session.browser.cwd.clone();
        let search = !session.browser.search.trim().is_empty();
        match session.browser.view {
            ViewMode::List | ViewMode::Details => ui
                .vertical(|ui| listing_tiles(ui, world, session, previews, &entries, search, &cwd)),
            _ => ui.horizontal_wrapped(|ui| {
                listing_tiles(ui, world, session, previews, &entries, search, &cwd)
            }),
        };
        return;
    }
    session.browser.rebuild_order();
    let slots = session.browser.tile_slots.as_ref().unwrap().clone();
    let entries = session.browser.listing.clone().unwrap_or_default();
    let size = match session.browser.view {
        ViewMode::List | ViewMode::Details => vec2(ui.available_width().max(1.0), ROW_H),
        ViewMode::Tiles => vec2(TILES_W, 44.0),
        mode => {
            let (tile, w) = tiles::icon_size(mode);
            vec2(w, tile.y + LABEL_H + 2.0)
        }
    };
    let cells = Cells::new(ui, slots.len(), size);
    if session.browser.scroll_to_selection && !ui.is_sizing_pass() {
        if let Some(index) = session
            .browser
            .order
            .iter()
            .position(|k| Some(k) == session.browser.selected.as_ref())
        {
            ui.scroll_to_rect_animation(
                cells.rect(index),
                Some(egui::Align::Center),
                egui::style::ScrollAnimation::none(),
            );
            // The real tile consumes the request when materialized. Columns can
            // still change next pass (scrollbar / resized dock); don't clear early.
        } else {
            session.browser.scroll_to_selection = false;
        }
    }
    let visible = cells.visible(ui.clip_rect(), slots.len());
    cells.reserve(ui);
    for index in visible {
        let slot = &slots[index];
        let Some(key) = session.browser.order.get(index) else {
            break;
        };
        let mut cell = ui.new_child(
            egui::UiBuilder::new()
                .id(ui.id().with(("cb_asset_cell", key)))
                .max_rect(cells.rect(index))
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        match slot {
            TileSlot::Asset(i) => entry_tiles(&mut cell, world, session, previews, &entries[*i]),
            TileSlot::Mesh {
                rel,
                label,
                meta,
                lod_head,
            } => {
                let key = key.clone();
                session.browser.request_visible_mesh_names(cell.ctx(), rel);
                let resp = mesh_tile(&mut cell, world, session, previews, &key, label, rel, *meta);
                if let Some((group, count)) = lod_head {
                    tiles::lod_collapse_arrow(&cell, session, group, *count, &resp);
                }
            }
        }
    }
}

pub(super) fn tree_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    session.browser.drop_folder = None;
    if session.browser.tree_rows.is_none() {
        session.browser.rebuild_tree_order();
    }
    let rows = session.browser.tree_rows.as_ref().unwrap().clone();
    let cells = Cells::new(
        ui,
        rows.len(),
        vec2(
            ui.available_width().max(1.0),
            ui.spacing().interact_size.y.max(18.0),
        ),
    );
    let focus = TreeFocus::new(ui, tree_navigation::focus_id());
    let browse_enabled = ui.is_enabled()
        && session.browser.rename_file.is_none()
        && session.browser.delete_pending.is_none()
        && !crate::editor::save_prompt::pending(session)
        && !crate::texture_picker::is_open(ui.ctx());
    let keys_enabled = browse_enabled
        && session.browser.editing.is_none()
        && !egui::DragAndDrop::has_any_payload(ui.ctx());
    if let Some(target) = focus
        .input(ui, keys_enabled)
        .and_then(|key| session.browser.tree_key(&rows, key))
    {
        let rect = cells.rect(target);
        if !ui.clip_rect().contains_rect(rect) {
            ui.scroll_to_rect_animation(rect, None, egui::style::ScrollAnimation::none());
        }
    }
    let clip = ui.clip_rect();
    let visible = cells.visible(clip, rows.len());
    // New Folder/F2 can request an editor outside the viewport. Keep its one
    // focused widget alive while it scrolls out, so Enter/Escape and focus loss
    // continue to commit/cancel exactly as for an on-screen row.
    let edit_row = session.browser.editing.as_ref().and_then(|path| {
        let is_editor = |row: &TreeRow| matches!(row, TreeRow::Directory { index, .. } if session.browser.tree_dirs.get(*index) == Some(path));
        session.browser.tree_edit_row.filter(|&i| rows.get(i).is_some_and(is_editor))
            .or_else(|| rows.iter().position(is_editor))
    });
    session.browser.tree_edit_row = edit_row;
    if session.browser.edit_focus_pending && !ui.is_sizing_pass() {
        if let Some(i) = edit_row.filter(|&i| !clip.contains_rect(cells.rect(i))) {
            ui.scroll_to_rect_animation(
                cells.rect(i),
                Some(egui::Align::Center),
                egui::style::ScrollAnimation::none(),
            );
        }
    }
    cells.reserve(ui);
    let cwd = session.browser.cwd.clone();
    let pinned = edit_row.filter(|i| !visible.contains(i));
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
    let tree_focused = keys_enabled && focus.active(ui);
    for index in visible.chain(pinned) {
        if session.browser.tree_rows.is_none() {
            break;
        }
        let row = &rows[index];
        let id = row.widget_id(ui.id(), &session.browser);
        let mut cell = ui.new_child(
            egui::UiBuilder::new()
                .id(id)
                .max_rect(cells.rect(index))
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        if !browse_enabled {
            cell.disable();
        }
        let gesture = tree_row_ui(&mut cell, world, session, &cwd, row);
        if gesture != RowGesture::None && browse_enabled {
            session
                .browser
                .tree_gesture(index, row, gesture, ui.input(|i| i.modifiers));
            focus.claim(ui);
        }
        if tree_focused
            && session
                .browser
                .tree_cursor
                .as_ref()
                .is_some_and(|c| c.matches(row, &session.browser))
        {
            focus.paint_cursor(&cell, cells.rect(index));
        }
    }
}

#[cfg(test)]
#[test]
fn gaps_and_exact_edges_skip_invisible_thumbnail_rows() {
    let cells = Cells {
        start: egui::pos2(0., -10.),
        size: vec2(90., 100.),
        step: vec2(98., 104.),
        columns: 3,
        rows: 4,
    };
    let range = |a, b| {
        cells.visible(
            Rect::from_min_max(egui::pos2(0., a), egui::pos2(300., b)),
            10,
        )
    };
    assert_eq!(range(0., 94.), 0..3);
    assert_eq!(range(90., 94.), 3..3);
    assert_eq!(range(89.5, 94.5), 0..6);
    assert_eq!(range(302., 500.), 9..10);
    assert_eq!(range(402., 500.), 10..10);
}
