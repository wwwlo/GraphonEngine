use super::*;
use crate::tree_controls::{SelectionMode, TreeFocus, TreeOwner};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Cursor {
    World,
    Entity(u64),
}

pub(super) fn focus_id() -> egui::Id {
    TreeOwner::Outliner.id()
}

pub(super) fn claim(ui: &egui::Ui, session: &mut EditorSession, cursor: Cursor) {
    session.outliner.cursor = Some(cursor);
    TreeFocus::existing(focus_id()).claim(ui);
}

pub(super) fn select(
    world: &World,
    session: &mut EditorSession,
    node: OutNode,
    id: u64,
    mode: SelectionMode,
    model: &HierarchyRows,
) {
    if mode == SelectionMode::CursorOnly || session.locked.contains(&id) {
        return;
    }
    match mode {
        SelectionMode::Replace => {
            session.select_entity_slot(world, node.slot());
            session.extra_selected.clear();
        }
        SelectionMode::Toggle => {
            if session.anchor_id(world).is_none() {
                session.select_entity_slot(world, node.slot());
            } else {
                session.toggle_extra_id(world, id);
            }
        }
        SelectionMode::Extend | SelectionMode::AddRange => {
            let Some((anchor, range)) = session.anchor_id(world).and_then(|anchor| {
                model
                    .selection_range(anchor, id)
                    .map(|range| (anchor, range))
            }) else {
                session.select_entity_slot(world, node.slot());
                session.extra_selected.clear();
                return;
            };
            let ids = range
                .iter()
                .copied()
                .filter(|v| *v != anchor && !session.locked.contains(v));
            if mode == SelectionMode::AddRange {
                let mut seen: HashSet<_> = session.extra_selected.iter().copied().collect();
                session
                    .extra_selected
                    .extend(ids.filter(|v| seen.insert(*v)));
            } else {
                session.extra_selected.clear();
                session.extra_selected.extend(ids);
            }
        }
        SelectionMode::CursorOnly => {}
    }
}

pub(super) fn activate(world: &mut World, session: &mut EditorSession, node: OutNode, id: u64) {
    if session.locked.contains(&id) || world.playing {
        return;
    }
    session.select_entity_slot(world, node.slot());
    session.extra_selected.clear();
    if let Some((c, r)) = session.selection_focus_bounds(world) {
        world.focus_camera_on(c, r.max(0.5));
        world.view_camera = None;
    }
}
