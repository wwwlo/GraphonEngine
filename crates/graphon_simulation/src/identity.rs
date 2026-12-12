use crate::SimulationError;
use serde::{Deserialize, Serialize};
use std::num::NonZeroU64;

macro_rules! persistent_ids {
    ($($name:ident),+ $(,)?) => {
        $(
            #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
            #[serde(transparent)]
            pub struct $name(NonZeroU64);

            impl $name {
                pub fn new(raw: u64) -> Result<Self, SimulationError> {
                    NonZeroU64::new(raw).map(Self).ok_or(SimulationError::ZeroId {
                        kind: stringify!($name),
                    })
                }

                pub const fn get(self) -> u64 {
                    self.0.get()
                }
            }

            impl TryFrom<u64> for $name {
                type Error = SimulationError;

                fn try_from(raw: u64) -> Result<Self, Self::Error> {
                    Self::new(raw)
                }
            }
        )+
    };
}

persistent_ids!(
    RegionId,
    PortalId,
    AssetUid,
    SmartObjectId,
    TaskId,
    ItemInstanceId
);

/// Monotonic logical time. Unlike persistent object IDs, tick zero is valid.
///
/// Persistent identity domains are distinct:
///
/// ```compile_fail
/// use graphon_simulation::{PersistentEntityId as AgentId, RegionId};
/// let agent = AgentId::new(1).unwrap();
/// let _: RegionId = agent;
/// ```
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct SimulationTick(u64);

impl SimulationTick {
    pub const ZERO: Self = Self(0);

    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    pub const fn get(self) -> u64 {
        self.0
    }

    pub fn checked_next(self) -> Result<Self, SimulationError> {
        self.0
            .checked_add(1)
            .map(Self)
            .ok_or(SimulationError::TimeOverflow)
    }
}
