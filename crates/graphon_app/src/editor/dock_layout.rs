//! Workspace topology belongs to editor preferences, not to the scene or panel contents.
use super::{dock_panes::DockPane, windows::DockSide, EditorSession};
use egui_tiles::{Linear, LinearDir, Tiles, Tree};

mod saved;
pub(crate) use saved::{deserialize_workspace, SavedDockLayout};

const WORKSPACE_ID: &str = "graphon_editor_workspace";
const REFERENCE_SIZE: egui::Vec2 = egui::vec2(1280.0, 720.0);
type PaneVisibility = [bool; DockPane::ALL.len()];

pub(crate) struct DockLayout {
    pub(super) tree: Tree<DockPane>,
    last_visible: Option<PaneVisibility>,
}

impl Default for DockLayout {
    fn default() -> Self {
        Self {
            tree: Tree::empty(WORKSPACE_ID),
            last_visible: None,
        }
    }
}

impl DockLayout {
    /// Build the default splits lazily, once we know the actual viewport and legacy settings.
    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(super) fn restore(saved: Option<&SavedDockLayout>) -> Self {
        Self {
            tree: saved
                .and_then(SavedDockLayout::build_tree)
                .unwrap_or_else(|| Tree::empty(WORKSPACE_ID)),
            last_visible: None,
        }
    }

    pub(super) fn snapshot(&self) -> Option<SavedDockLayout> {
        SavedDockLayout::capture(&self.tree)
    }

    #[cfg(test)]
    pub(super) fn sync(&mut self, session: &EditorSession) {
        self.sync_sized(session, REFERENCE_SIZE);
    }

    pub(super) fn sync_sized(&mut self, session: &EditorSession, size: egui::Vec2) {
        let visible = DockPane::ALL.map(|pane| {
            let (open, docked) = pane.flags(session);
            open && docked
        });
        if self.last_visible == Some(visible) {
            return;
        }
        if self.tree.root.is_none() {
            self.tree = default_tree(size, session.browser.dock_height);
        }
        // Visibility is owned by the legacy commands (shortcuts, float headers, menus).
        // Invisible tiles retain their parent, index and split shares.
        for (index, pane) in DockPane::ALL.into_iter().enumerate() {
            let was_visible = self.last_visible.map(|prev| prev[index]);
            if was_visible == Some(visible[index]) {
                continue;
            }
            if let Some(id) = self.tree.tiles.find_pane(&pane) {
                self.tree.set_visible(id, visible[index]);
                if visible[index] && was_visible == Some(false) {
                    self.tree.make_active(|tile, _| tile == id);
                }
            }
        }
        self.last_visible = Some(visible);
    }
}

fn default_tree(size: egui::Vec2, browser_height: Option<f32>) -> Tree<DockPane> {
    let mut tiles = Tiles::default();
    let mut left = Vec::new();
    let mut right = Vec::new();
    let mut bottom = Vec::new();
    for pane in DockPane::ALL {
        if pane == DockPane::Scene {
            continue;
        }
        let siblings = match pane.side() {
            DockSide::Left => &mut left,
            DockSide::Right => &mut right,
            DockSide::Bottom => &mut bottom,
        };
        siblings.push(tiles.insert_pane(pane));
    }
    let scene = tiles.insert_pane(DockPane::Scene);
    let center = tiles.insert_tab_tile(vec![scene]);
    let left = tiles.insert_tab_tile(left);
    let right = tiles.insert_tab_tile(right);
    let bottom = tiles.insert_tab_tile(bottom);

    let width = finite_positive(size.x).unwrap_or(REFERENCE_SIZE.x);
    let left_width = (260.0 / width).min(0.28);
    let right_width = (250.0 / width).min(0.28);
    let mut row = Linear::new(LinearDir::Horizontal, vec![left, center, right]);
    // Keep shares close to 1 so subsequent splits have sensible proportions too.
    for (id, fraction) in [
        (left, left_width),
        (center, 1.0 - left_width - right_width),
        (right, right_width),
    ] {
        row.shares.set_share(id, 3.0 * fraction);
    }
    let row = tiles.insert_container(row);
    let height = finite_positive(size.y).unwrap_or(REFERENCE_SIZE.y);
    let bottom_fraction =
        (browser_height.and_then(finite_positive).unwrap_or(260.0) / height).clamp(0.1, 0.6);
    let root = tiles.insert_container(Linear::new_binary(
        LinearDir::Vertical,
        [row, bottom],
        1.0 - bottom_fraction,
    ));
    Tree::new(WORKSPACE_ID, root, tiles)
}

fn finite_positive(x: f32) -> Option<f32> {
    (x.is_finite() && x > 0.0).then_some(x)
}

#[cfg(test)]
mod tests;
