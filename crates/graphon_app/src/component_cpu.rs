//! Per-editor-frame, main-thread component profiling. Timings are inclusive wall time per
//! section, not GPU timings or a partition of the whole frame. Unvisited sections stay absent.
//! The disabled path reads a TLS flag and neither allocates nor reads the clock.
use std::{cell::Cell, fmt::Write as _, marker::PhantomData, rc::Rc, time::Instant};

#[repr(usize)]
#[derive(Clone, Copy)]
pub(crate) enum Section {
    Registry,
    Behavior,
    Footstep,
    Audio,
    Inspector,
}

#[repr(usize)]
#[derive(Clone, Copy)]
pub(crate) enum Count {
    Active,
    Dirty,
    Events,
    Queries,
    Missing,
    LogicalVoices,
    PhysicalSources,
}

const SECTIONS: usize = 5;
const COUNTS: usize = 7;
const SLOTS: usize = 64;
pub(crate) const COLUMNS: &[&str] = &[
    "component_registry_ms",
    "component_behavior_ms",
    "component_footstep_query_ms",
    "component_audio_gather_ms",
    "component_inspector_ms",
    "component_active_graphs",
    "component_dirty_owners",
    "component_events",
    "component_footstep_queries",
    "component_missing_refs",
    "audio_logical_voices",
    "audio_emitter_sources",
];

#[derive(Default, Debug, Clone, Copy)]
pub(crate) struct Snapshot {
    ns: [u64; SECTIONS],
    seen: u8,
    counts: [u64; COUNTS],
}

// Separate flag from the sample so the disabled fast path never copies a sample.
thread_local! {
    static ENABLED: Cell<bool> = const { Cell::new(false) };
    static FRAME: Cell<Snapshot> = const { Cell::new(Snapshot {
        ns: [0; SECTIONS], seen: 0, counts: [0; COUNTS],
    }) };
}

pub(crate) fn begin(enabled: bool) {
    ENABLED.set(enabled);
    if enabled {
        FRAME.set(Snapshot::default());
    }
}
pub(crate) fn finish() -> Option<Snapshot> {
    ENABLED.replace(false).then(|| FRAME.get())
}

#[must_use]
pub(crate) struct Scope(Option<(Section, Instant)>, PhantomData<Rc<()>>);
pub(crate) fn scope(s: Section) -> Scope {
    Scope(ENABLED.get().then(|| (s, Instant::now())), PhantomData)
}
impl Drop for Scope {
    fn drop(&mut self) {
        if let Some((s, start)) = self.0 {
            let i = s as usize;
            let mut f = FRAME.get();
            f.seen |= 1 << i;
            f.ns[i] = f.ns[i].saturating_add(start.elapsed().as_nanos() as u64);
            FRAME.set(f);
        }
    }
}
pub(crate) fn set(c: Count, n: usize) {
    if ENABLED.get() {
        let mut f = FRAME.get();
        f.counts[c as usize] = n as u64;
        FRAME.set(f);
    }
}
pub(crate) fn add(c: Count, n: usize) {
    if ENABLED.get() {
        let mut f = FRAME.get();
        let k = c as usize;
        f.counts[k] = f.counts[k].saturating_add(n as u64);
        FRAME.set(f);
    }
}

#[derive(Clone, Copy, Default)]
struct Entry {
    id: u64,
    sample: Option<Snapshot>,
}
pub(crate) struct Sources {
    slots: [Entry; SLOTS],
}
impl Default for Sources {
    fn default() -> Self {
        Self {
            slots: [Entry::default(); SLOTS],
        }
    }
}
impl Sources {
    pub(crate) fn record(&mut self, id: u64, sample: Option<Snapshot>) {
        self.slots[id as usize % SLOTS] = Entry { id, sample };
    }
    pub(crate) fn get(&self, id: u64) -> Option<Snapshot> {
        let slot = self.slots[id as usize % SLOTS];
        (slot.id == id).then_some(slot.sample).flatten()
    }
}
pub(crate) fn csv(out: &mut String, snapshot: Option<Snapshot>) {
    if let Some(f) = snapshot {
        for (i, ns) in f.ns.iter().enumerate() {
            out.push(';');
            if f.seen & (1 << i) != 0 {
                let _ = write!(out, "{:.6}", *ns as f64 / 1e6);
            }
        }
        for n in f.counts {
            let _ = write!(out, ";{n}");
        }
    } else {
        for _ in COLUMNS {
            out.push(';');
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn component_profile_resets_and_keeps_unvisited_sections_blank() {
        begin(true);
        add(Count::Dirty, 2);
        add(Count::Dirty, 3);
        set(Count::Active, 8);
        set(Count::Active, 4);
        {
            let _scope = scope(Section::Registry);
        }
        let first = finish().expect("captured frame");
        assert_eq!(first.counts[Count::Dirty as usize], 5);
        assert_eq!(first.counts[Count::Active as usize], 4);
        let mut row = String::new();
        csv(&mut row, Some(first));
        let cells: Vec<_> = row.split(';').skip(1).collect();
        assert_eq!(cells.len(), COLUMNS.len());
        assert!(!cells[0].is_empty());
        assert!(cells[1].is_empty(), "untouched is not 0 ms");
        begin(false);
        add(Count::Dirty, 100);
        {
            let _scope = scope(Section::Behavior);
        }
        assert!(finish().is_none());
        begin(true);
        let next = finish().unwrap();
        assert_eq!(next.counts, [0; COUNTS]);
        assert_eq!(next.seen, 0);
    }
    #[test]
    fn component_capture_follows_submitted_build_not_delivery_order() {
        let mut sources = Sources::default();
        begin(true);
        set(Count::Active, 18);
        sources.record(1, finish());
        sources.record(2, None);
        assert_eq!(sources.get(1).unwrap().counts[Count::Active as usize], 18);
        assert!(sources.get(2).is_none());
        sources.record(1 + SLOTS as u64, Some(Snapshot::default()));
        assert!(sources.get(1).is_none());
        let mut s = String::new();
        csv(&mut s, None);
        assert_eq!(s, ";".repeat(COLUMNS.len()));
    }
}
