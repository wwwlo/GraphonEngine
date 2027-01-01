//! Stable logical identity for the canonical GPU Object storage.
//!
//! Render passes still consume the existing dense physical Object indices.
//! This registry maps a generational handle to that physical index; no second
//! GPU record buffer, material bucket or draw-index space is introduced.
//! Slots are retired for multiple submitted frames before they can be reused.

use std::collections::{HashMap, HashSet, VecDeque};

use crate::snapshot::InstanceSnapshot;

const RETIRE_FRAMES: u64 = 3;

/// Stable identity of an object record even when the dense GPU index changes.
/// A freed slot is only reused with a strictly larger generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct InstanceId {
    pub slot: u32,
    pub generation: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Key {
    object_id: u64,
    section: u32,
    ordinal: u32,
}

struct Slot {
    generation: u32,
    key: Option<Key>,
    physical_index: Option<usize>,
}

/// Metadata for the one canonical GPU Object buffer. This deliberately owns
/// no wgpu resources and never duplicates the instance record storage.
#[derive(Default)]
pub(crate) struct InstanceDatabase {
    slots: Vec<Slot>,
    by_key: HashMap<Key, InstanceId>,
    dense_handles: Vec<InstanceId>,
    free: Vec<u32>,
    retired: VecDeque<(u64, u32)>,
    frame: u64,
    scene_serial: Option<u64>,
}

impl InstanceDatabase {
    pub(crate) fn begin_frame(&mut self) {
        self.frame = self.frame.wrapping_add(1);
        while self
            .retired
            .front()
            .is_some_and(|(ready, _)| *ready <= self.frame)
        {
            let (_, slot) = self.retired.pop_front().unwrap();
            let entry = &mut self.slots[slot as usize];
            debug_assert!(entry.key.is_none());
            entry.generation = entry
                .generation
                .checked_add(1)
                .expect("InstanceId generation space exhausted");
            self.free.push(slot);
        }
    }

    fn retire(&mut self, key: Key) {
        let Some(id) = self.by_key.remove(&key) else {
            return;
        };
        let slot = &mut self.slots[id.slot as usize];
        debug_assert_eq!(slot.generation, id.generation);
        slot.key = None;
        slot.physical_index = None;
        self.retired
            .push_back((self.frame.saturating_add(RETIRE_FRAMES), id.slot));
    }

    fn allocate(&mut self, key: Key) -> InstanceId {
        let slot = if let Some(slot) = self.free.pop() {
            slot
        } else {
            let slot = u32::try_from(self.slots.len()).expect("InstanceId slot space exhausted");
            self.slots.push(Slot {
                generation: 1,
                key: None,
                physical_index: None,
            });
            slot
        };
        let entry = &mut self.slots[slot as usize];
        debug_assert!(entry.key.is_none());
        entry.key = Some(key);
        let id = InstanceId {
            slot,
            generation: entry.generation,
        };
        self.by_key.insert(key, id);
        id
    }

    /// Reconcile on a structural or cache-invalidating frame, never during
    /// unchanged steady-state frames. Key ordinal disambiguates multiple
    /// draw surfaces sharing an entity object_id and section.
    pub(crate) fn reconcile(&mut self, scene_serial: u64, instances: &[InstanceSnapshot]) {
        if self.scene_serial != Some(scene_serial) {
            let keys: Vec<_> = self.by_key.keys().copied().collect();
            for key in keys {
                self.retire(key);
            }
            self.scene_serial = Some(scene_serial);
        }
        let mut occurrences = HashMap::<(u64, u32), u32>::new();
        let mut seen = HashSet::with_capacity(instances.len());
        let mut next = Vec::with_capacity(instances.len());
        for (physical_index, instance) in instances.iter().enumerate() {
            let prefix = (instance.object_id, instance.section);
            let ordinal = occurrences.entry(prefix).or_default();
            let key = Key {
                object_id: prefix.0,
                section: prefix.1,
                ordinal: *ordinal,
            };
            *ordinal = ordinal
                .checked_add(1)
                .expect("duplicate instance ordinal exhausted");
            seen.insert(key);
            let handle = self
                .by_key
                .get(&key)
                .copied()
                .unwrap_or_else(|| self.allocate(key));
            self.slots[handle.slot as usize].physical_index = Some(physical_index);
            next.push(handle);
        }
        let removed: Vec<_> = self
            .by_key
            .keys()
            .filter(|key| !seen.contains(key))
            .copied()
            .collect();
        for key in removed {
            self.retire(key);
        }
        self.dense_handles = next;
    }

    pub(crate) fn dense_handle(&self, index: usize) -> Option<InstanceId> {
        self.dense_handles.get(index).copied()
    }

    pub(crate) fn physical_index(&self, id: InstanceId) -> Option<usize> {
        self.slots
            .get(id.slot as usize)
            .filter(|slot| slot.generation == id.generation && slot.key.is_some())
            .and_then(|slot| slot.physical_index)
    }

    pub(crate) fn count(&self) -> usize {
        self.dense_handles.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Mat4;

    fn instance(object_id: u64, section: u32) -> InstanceSnapshot {
        InstanceSnapshot {
            mesh: crate::mesh::MeshId(0),
            model: Mat4::IDENTITY,
            prev_model: Mat4::IDENTITY,
            material: Default::default(),
            transparent: false,
            cast_shadows: true,
            skin_base: 0,
            section,
            sectioned: false,
            object_id,
            lod_override: None,
            lod_fade: 0.,
            morph_weights: Vec::new(),
            refl_probe: 0,
        }
    }

    #[test]
    fn stable_handles_across_dense_reordering() {
        let mut db = InstanceDatabase::default();
        db.begin_frame();
        db.reconcile(10, &[instance(1, 0), instance(2, 0)]);
        let one = db.dense_handle(0).unwrap();
        let two = db.dense_handle(1).unwrap();
        db.begin_frame();
        db.reconcile(10, &[instance(2, 0), instance(1, 0)]);
        assert_eq!(db.dense_handle(0), Some(two));
        assert_eq!(db.dense_handle(1), Some(one));
        assert_eq!(db.physical_index(one), Some(1));
        assert_eq!(db.physical_index(two), Some(0));
    }

    #[test]
    fn removed_slots_are_retired_then_reused_with_new_generation() {
        let mut db = InstanceDatabase::default();
        db.begin_frame();
        db.reconcile(10, &[instance(1, 0)]);
        let first = db.dense_handle(0).unwrap();
        db.begin_frame();
        db.reconcile(10, &[]);
        assert_eq!(db.physical_index(first), None);
        db.begin_frame();
        db.reconcile(10, &[instance(2, 0)]);
        assert_ne!(db.dense_handle(0).unwrap().slot, first.slot);
        // Three submitted frames pass after retirement before reuse.
        db.begin_frame();
        db.begin_frame();
        db.reconcile(10, &[instance(2, 0), instance(3, 0)]);
        let next = db.dense_handle(1).unwrap();
        assert_eq!(next.slot, first.slot);
        assert!(next.generation > first.generation);
        assert_eq!(db.physical_index(first), None);
        assert_eq!(db.physical_index(next), Some(1));
    }

    #[test]
    fn scene_swap_invalidates_old_handles_and_duplicate_surfaces_are_distinct() {
        let mut db = InstanceDatabase::default();
        db.begin_frame();
        db.reconcile(11, &[instance(8, 0), instance(8, 0), instance(8, 1)]);
        let handles: Vec<_> = (0..3).map(|i| db.dense_handle(i).unwrap()).collect();
        assert_eq!(handles.iter().collect::<HashSet<_>>().len(), 3);
        db.begin_frame();
        db.reconcile(12, &[instance(8, 0)]);
        assert!(handles
            .into_iter()
            .all(|id| db.physical_index(id).is_none()));
        assert_eq!(db.count(), 1);
    }
}
