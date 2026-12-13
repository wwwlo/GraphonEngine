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
            .simulation_session
            .as_mut()
            .ok_or("no Simulation LOD session")?;
        session
            .living
            .system
            .subsystems
            .set_budget(channel, budget)
            .map_err(|error| format!("{error:?}"))
    }

    pub fn simulation_representation_budget(
        &self,
        channel: SimulationChannel,
    ) -> Option<SubsystemBudget> {
        self.simulation_session
            .as_ref()?
            .living
            .system
            .subsystems
            .budget(channel)
    }

    /// Current host work and most recent failure for a managed scene object.
    pub fn simulation_representation_transition(
        &self,
        entity: AgentId,
        channel: SimulationChannel,
    ) -> Option<graphon_simulation::RepresentationTransition<'_>> {
        let session = self.simulation_session.as_ref()?;
        session.living.system.entities().object(entity)?;
        Some(
            session
                .living
                .system
                .subsystems
                .transition(graphon_simulation::SubsystemKey { entity, channel }),
        )
    }

    pub fn simulation_representation_epoch(&self) -> Option<SimulationEpoch> {
        Some(
            self.simulation_session
                .as_ref()?
                .living
                .system
                .subsystems
                .epoch(),
        )
    }
}

impl World {
    /// Recreate bindings through the same validated host requests as live Play.
    /// No serialized token, sequence or backend handle can acknowledge this work.
    pub(in crate::world) fn restore_representation_queue(
        &mut self,
        requests: &[QueuedRepresentation],
        failures: &[graphon_simulation::RepresentationFailure],
    ) -> Result<(), String> {
        for request in requests {
            let id = request.entity;
            let enabled = request.enabled;
            let priority = request.priority;
            match request.channel {
                SimulationChannel::Audio => self.simulation_request_audio(id, enabled, priority)?,
                SimulationChannel::Rendering => {
                    self.simulation_request_rendering(id, enabled, priority)?
                }
                SimulationChannel::Behavior => {
                    self.simulation_request_behavior(id, enabled, priority)?
                }
                SimulationChannel::Navigation => {
                    self.simulation_request_navigation(id, enabled, priority)?
                }
                SimulationChannel::Perception => {
                    self.simulation_request_perception(id, enabled, priority)?
                }
                SimulationChannel::Animation => {
                    self.simulation_request_animation(id, enabled, priority)?
                }
                SimulationChannel::Physics => {
                    self.simulation_request_physics(id, enabled, priority)?
                }
            }
            let key = graphon_simulation::SubsystemKey {
                entity: id,
                channel: request.channel,
            };
            let token = self
                .simulation_session
                .as_ref()
                .and_then(|s| s.living.system.subsystems.pending(key))
                .ok_or("queued operation conflicts with applied state")?;
            if token.owner_generation != request.generation {
                return Err("stale saved representation generation".into());
            }
        }
        let session = self
            .simulation_session
            .as_mut()
            .ok_or("missing simulation session")?;
        for failure in failures {
            let id = failure.entity;
            let owner = session
                .living
                .system
                .entities()
                .object(id)
                .ok_or("unknown failed representation owner")?;
            if owner.lifecycle().representation()
                != graphon_simulation::RepresentationPhase::Attached
                || session
                    .living
                    .system
                    .residency
                    .owner(owner.payload().node_uid)
                    != Some(owner.payload().region)
            {
                return Err("failed representation owner is not resident".into());
            }
            let suspended = match failure.channel {
                SimulationChannel::Audio => session.suspended_audio.contains_key(&id),
                SimulationChannel::Rendering => session.suspended_rendering.contains_key(&id),
                SimulationChannel::Behavior => session.suspended_behavior.contains_key(&id),
                SimulationChannel::Animation => session.suspended_animation.contains_key(&id),
                SimulationChannel::Navigation => session.suspended_navigation.contains_key(&id),
                SimulationChannel::Perception => session.suspended_perception.contains_key(&id),
                SimulationChannel::Physics => session.suspended_physics.contains_key(&id),
            };
            if suspended != (failure.operation == graphon_simulation::SubsystemOperation::Attach) {
                return Err("failed operation conflicts with applied state".into());
            }
            session
                .living
                .system
                .subsystems
                .restore_failure(failure.clone(), owner.generation())
                .map_err(|error| format!("invalid saved representation failure: {error:?}"))?;
        }
        Ok(())
    }
}
