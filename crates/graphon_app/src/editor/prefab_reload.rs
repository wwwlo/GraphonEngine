//! Editor ownership/selection follows derived node IDs, never previous indices.
use super::{Command, EditorSession};
use crate::world::World;

impl EditorSession {
    pub(crate) fn drain_prefab_reloads(&mut self, world: &mut World) {
        // Do not publish into a drag or between press/release of an index-based transaction.
        if !world.has_pending_prefab_reloads()
            || self.gizmo_drag.is_some()
            || self.collider_drag.is_some()
            || self.brush_drag.is_some()
            || !self.grass_drags.is_empty()
            || self.anim_editor.curve_drag_active
            || self.spline_drag.is_some()
        {
            return;
        }
        let start = std::time::Instant::now();
        let anchor = self.anchor_id(world);
        let object_id =
            |slot: Option<usize>| slot.and_then(|i| world.instances.get(i)).map(|o| o.id);
        let actor = object_id(self.anim_object);
        let retarget = object_id(self.anim_retarget_source);
        let mut anim_revision_changed = false;
        let mut retarget_revision_changed = false;
        let mut touched = false;
        for _ in 0..4 {
            match world.next_prefab_reload() {
                None => break,
                Some(Err(e)) => {
                    log::warn!("Prefab reload: {e}");
                    self.add_toast(crate::toast::Kind::Warn, format!("Префаб не обновлён: {e}"));
                }
                Some(Ok(report)) => {
                    touched |= report.touched;
                    anim_revision_changed |= actor.is_some_and(|id| {
                        report.rebound_animators.contains(&id) || report.removed.contains(&id)
                    });
                    retarget_revision_changed |= retarget.is_some_and(|id| {
                        report.rebound_animators.contains(&id) || report.removed.contains(&id)
                    });
                    if let Some(s) = self
                        .scenes
                        .iter_mut()
                        .find(|s| s.entity_ids.contains(&report.holder))
                    {
                        for id in report.removed {
                            s.entity_ids.remove(&id);
                        }
                        s.entity_ids.extend(report.added);
                    }
                }
            }
            if start.elapsed() >= std::time::Duration::from_millis(2) {
                break;
            }
        }
        if !touched {
            return;
        }
        let actor_slot = actor.and_then(|id| world.index_of_id(id));
        let source_slot = retarget.and_then(|id| world.index_of_id(id));
        if self.anim_object != actor_slot || anim_revision_changed {
            self.anim_object = actor_slot;
            self.anim_events_clip = None;
            self.anim_editor = Default::default();
        }
        if self.anim_retarget_source != source_slot
            || retarget_revision_changed
            || anim_revision_changed
        {
            self.anim_retarget_source = source_slot;
            self.anim_retarget_overrides.clear();
        }
        if let Some(id) = anchor {
            if let Some(slot) = Self::entity_slot_of_id(world, id) {
                if self.anchor_slot(world) != Some(slot) {
                    self.select_entity_slot(world, slot);
                }
            } else {
                self.clear_entity_selection();
            }
        }
        self.sync_selection(world);
        self.icon_hits.clear();
        self.pending_context_menu = None;
        self.refs_dirty = true;
        // Positional entity snapshots can overwrite a freshly propagated node or a
        // different occupant of its former slot. Keep independent asset commands and checked
        // disk transactions (notably the Apply/Undo which caused this propagation).
        let mut discarded = 0;
        for stack in [&mut self.undo, &mut self.redo] {
            let len = stack.len();
            // Resource-only commands target assets, not positional live entity slots.
            stack.retain(|cmd| {
                matches!(cmd, Command::PrefabApply(_)) || !super::undo::cmd_touches_scene(cmd)
            });
            discarded += len - stack.len();
        }
        if discarded != 0 {
            self.add_toast(
                crate::toast::Kind::Warn,
                "Префаб обновлён. Устаревшая история до смены версии недоступна.",
            );
        }
    }
}
