//! Stable A-Life persistence envelope. Capture only after the owner-thread
//! commit barrier: no worker commands, transient entity handles or GPU state.
use crate::{LivingWorld, LivingWorldCheckpoint, WorldSimulationError};
use serde::{Deserialize, Serialize};
#[derive(Clone, Debug, PartialEq)]
pub enum PersistenceError {
    UnsupportedVersion(u32),
    Corrupt,
    Invalid(WorldSimulationError),
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AlifePersistedState {
    pub schema: u32,
    pub world: LivingWorldCheckpoint,
    #[serde(default)]
    pub authoring_revision: u64,
    #[serde(default)]
    pub content_fingerprint: u64,
}
impl AlifePersistedState {
    pub const CURRENT: u32 = 2;
    pub fn capture(world: &LivingWorld, authoring_revision: u64, content_fingerprint: u64) -> Self {
        Self {
            schema: Self::CURRENT,
            world: world.checkpoint(),
            authoring_revision,
            content_fingerprint,
        }
    }
    /// Explicit migration of an opt-in v1 checkpoint. Live scene/graphics
    /// bindings are intentionally excluded and must be reconciled separately.
    pub fn migrate(mut self) -> Result<Self, PersistenceError> {
        match self.schema {
            1 => {
                self.world.schema = 2;
                self.schema = Self::CURRENT;
                Ok(self)
            }
            Self::CURRENT => Ok(self),
            v => Err(PersistenceError::UnsupportedVersion(v)),
        }
    }
    pub fn restore(self, content_fingerprint: u64) -> Result<LivingWorld, PersistenceError> {
        let state = self.migrate()?;
        if state.content_fingerprint != 0
            && content_fingerprint != 0
            && state.content_fingerprint != content_fingerprint
        {
            return Err(PersistenceError::Corrupt);
        }
        LivingWorld::restore(state.world).map_err(PersistenceError::Invalid)
    }
}
