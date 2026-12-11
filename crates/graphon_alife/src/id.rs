use crate::AlifeError;
use serde::{Deserialize, Serialize};
use std::num::NonZeroU64;

macro_rules! persistent_ids {
    ($($name:ident),+ $(,)?) => {
        $(
            #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
            #[serde(transparent)]
            pub struct $name(NonZeroU64);

            impl $name {
                pub fn new(raw: u64) -> Result<Self, AlifeError> {
                    NonZeroU64::new(raw).map(Self).ok_or(AlifeError::ZeroId {
                        kind: stringify!($name),
                    })
                }

                pub const fn get(self) -> u64 {
                    self.0.get()
                }
            }

            impl TryFrom<u64> for $name {
                type Error = AlifeError;

                fn try_from(raw: u64) -> Result<Self, Self::Error> {
                    Self::new(raw)
                }
            }
        )+
    };
}

// Agent identity shares the persistent simulation domain.
pub use graphon_simulation::PersistentEntityId as AgentId;
persistent_ids!(
    RegionId,
    PortalId,
    TerrainId,
    SmartObjectId,
    TaskId,
    SquadId,
    FactionId,
    EventId,
    ItemId,
    ItemInstanceId,
    SpawnerId,
    AssetUid,
);

/// Monotonic logical time. Unlike persistent object IDs, tick zero is valid.
///
/// Persistent identity domains are distinct:
///
/// ```compile_fail
/// use graphon_alife::{AgentId, RegionId};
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

    pub fn checked_next(self) -> Result<Self, AlifeError> {
        self.0
            .checked_add(1)
            .map(Self)
            .ok_or(AlifeError::TimeOverflow)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_nonzero_and_round_trip_without_float_conversion() {
        let id = AgentId::new(u64::MAX).unwrap();
        assert_eq!(id.get(), u64::MAX);
        let yaml = serde_yaml_ng::to_string(&id).unwrap();
        assert_eq!(serde_yaml_ng::from_str::<AgentId>(&yaml).unwrap(), id);
        assert!(AgentId::new(0).is_err());
        assert!(RegionId::try_from(0).is_err());
        assert!(serde_yaml_ng::from_str::<AgentId>("0").is_err());
        assert!(serde_yaml_ng::from_str::<AgentId>("-1").is_err());
        assert!(serde_yaml_ng::from_str::<AgentId>("1.5").is_err());
    }

    #[test]
    fn ticks_allow_zero_and_reject_wraparound() {
        assert_eq!(SimulationTick::default(), SimulationTick::ZERO);
        assert_eq!(SimulationTick::ZERO.checked_next().unwrap().get(), 1);
        assert_eq!(
            SimulationTick::new(u64::MAX).checked_next(),
            Err(AlifeError::TimeOverflow)
        );
    }
}
