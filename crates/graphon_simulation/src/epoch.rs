use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_EPOCH: AtomicU64 = AtomicU64::new(1);

/// Process-local identity of one runtime owner. Never serialized into a save.
/// Restoring a checkpoint creates a new owner and invalidates earlier callbacks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SimulationEpoch(u64);

impl SimulationEpoch {
    pub fn allocate() -> Self {
        let value = NEXT_EPOCH
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(1)
            })
            .expect("simulation epoch space exhausted");
        Self(value)
    }

    pub fn get(self) -> u64 {
        self.0
    }
}
