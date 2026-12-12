use super::*;
use graphon_simulation::{SimulationEpoch, SubsystemBudget};

impl World {
    /// Configure an independent channel's queues and per-frame host work limits.
    pub fn simulation_set_representation_budget(
        &mut self,
        channel: SimulationChannel,
        budget: SubsystemBudget,
    ) -> Result<(), String> {
        let session = self
            .alife_session
            .as_mut()
            .ok_or("no Simulation LOD session")?;
        session
            .subsystems
            .set_budget(channel, budget)
            .map_err(|error| format!("{error:?}"))
    }

    pub fn simulation_representation_budget(
        &self,
        channel: SimulationChannel,
    ) -> Option<SubsystemBudget> {
        self.alife_session.as_ref()?.subsystems.budget(channel)
    }

    pub fn simulation_representation_epoch(&self) -> Option<SimulationEpoch> {
        Some(self.alife_session.as_ref()?.subsystems.epoch())
    }
}
