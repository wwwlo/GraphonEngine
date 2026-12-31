//! Small, independent views into private component metadata for prefab overrides.
//! Graph membership and slot identities must be copied as one value; enable bits
//! are independent per local slot, and unrelated extension fields stay intact.
use super::{ComponentGraphSlot, ComponentMetadata};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GraphAssignments<T> {
    pub assets: Vec<T>,
    pub slots: Vec<ComponentGraphSlot>,
    pub next_id: u64,
}

impl ComponentMetadata {
    pub(crate) fn prefab_graphs<T: Clone>(&self, assets: &[T]) -> GraphAssignments<T> {
        let data = self.0.as_deref();
        GraphAssignments {
            assets: assets.to_vec(),
            slots: data.map_or_else(Vec::new, |s| s.graph_slots.clone()),
            next_id: data.map_or(0, |s| s.next_id),
        }
    }

    pub(crate) fn set_prefab_graphs<T>(&mut self, value: GraphAssignments<T>) -> Option<Vec<T>> {
        let mut ids = BTreeSet::new();
        if value.slots.len() > value.assets.len()
            || value.slots.iter().any(|slot| {
                slot.uid == 0 || !matches!(slot.id >> 60, 1 | 2) || !ids.insert(slot.id)
            })
        {
            return None;
        }
        let stored = self.edit();
        stored.graph_slots = value.slots;
        stored.next_id = value.next_id;
        self.prune();
        Some(value.assets)
    }

    pub(crate) fn prefab_disabled(&self) -> impl Iterator<Item = u64> + '_ {
        self.0.iter().flat_map(|m| m.disabled.iter().copied())
    }

    pub(crate) fn prefab_replace_slots(&mut self, slots: Vec<ComponentGraphSlot>) {
        if slots.is_empty() {
            if let Some(m) = self.0.as_mut() {
                m.graph_slots.clear();
            }
            self.prune();
        } else {
            self.edit().graph_slots = slots;
        }
    }

    pub(crate) fn prefab_runtime_equal(&self, other: &Self, uids: &[u64]) -> bool {
        // Legacy identity allocation counters are serialization bookkeeping.
        // An implicit legacy slot and its materialized identity denote the same attachment.
        self.prefab_disabled().eq(other.prefab_disabled())
            && self.prefab_surface_present() == other.prefab_surface_present()
            && self.graph_slots(uids) == other.graph_slots(uids)
            && self.profile_refs().eq(other.profile_refs())
            && self.linked_schema_refs().eq(other.linked_schema_refs())
            && self
                .0
                .as_deref()
                .map(|m| &m.unknown)
                .filter(|m| !m.is_empty())
                == other
                    .0
                    .as_deref()
                    .map(|m| &m.unknown)
                    .filter(|m| !m.is_empty())
    }

    pub(crate) fn prefab_enabled(&self, id: u64) -> bool {
        self.is_enabled(id)
    }
    pub(crate) fn prefab_set_enabled(&mut self, id: u64, value: bool) {
        self.set_enabled(id, value);
    }

    pub(crate) fn prefab_surface_present(&self) -> bool {
        self.explicit_surface()
    }
    pub(crate) fn prefab_set_surface_present(&mut self, present: bool) {
        if present {
            self.edit().surface_binding = true;
        } else if let Some(m) = self.0.as_mut() {
            m.surface_binding = false;
            self.prune();
        }
    }
}
