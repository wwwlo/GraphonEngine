//! Owner-thread audio representation for a single authored looping child.
use super::*;
use graphon_audio::{AudioSystem, EmitterFrame};
use graphon_simulation::{SubsystemCompletion, SubsystemKey, SubsystemOperation, SubsystemToken};

pub(super) fn audio_key(id: AgentId) -> SubsystemKey {
    SubsystemKey {
        entity: id,
        channel: SimulationChannel::Audio,
    }
}
fn child_emitter(world: &World, node: u64) -> Result<&AudioEmitter, String> {
    let mut children = world.emitters.iter().filter(|e| e.parent == Some(node));
    let emitter = children.next().ok_or("no direct child audio emitter")?;
    if children.next().is_some()
        || !emitter.looping
        || emitter.name.is_empty()
        || world
            .emitters
            .iter()
            .filter(|e| e.name == emitter.name)
            .count()
            != 1
        || world
            .bg_sounds
            .iter()
            .any(|s| s.owner == node || s.name == emitter.name)
        || world.audio_buffers.id_of(&emitter.buffer).is_none()
        || !emitter.position().is_finite()
        || !emitter.gain.is_finite()
        || emitter.gain < 0.
        || !emitter.pitch.is_finite()
        || emitter.pitch <= 0.
        || !emitter.reference_distance.is_finite()
        || emitter.reference_distance < 0.
        || !emitter.max_distance.is_finite()
        || emitter.max_distance < emitter.reference_distance
    {
        return Err("audio LOD requires one uniquely named valid looping child emitter".into());
    }
    Ok(emitter)
}
impl AlifeSession {
    fn audio_owner(&self, id: AgentId) -> Result<(u64, RegionId, u64), String> {
        let r = self
            .living
            .runtime()
            .registry()
            .object(id)
            .ok_or("unknown audio owner")?;
        if r.lifecycle().representation() != graphon_simulation::RepresentationPhase::Attached
            || self.living.residency.owner(r.payload().node_uid) != Some(r.payload().region)
        {
            return Err("audio owner is not resident".into());
        }
        Ok((r.payload().node_uid, r.payload().region, r.generation()))
    }
    fn request_audio(
        &mut self,
        world: &World,
        id: AgentId,
        enabled: bool,
        priority: i32,
    ) -> Result<(), String> {
        let (node, region, generation) = self.audio_owner(id)?;
        let emitter = child_emitter(world, node)?;
        if self.living.residency.owner(emitter.id) != Some(region) {
            return Err("audio emitter region mismatch".into());
        }
        let key = audio_key(id);
        if self.subsystems.pending(key).is_some() {
            return Err("audio transition pending".into());
        }
        let suspended = self.suspended_audio.get(&id);
        if suspended.is_some_and(|e| *e != emitter.id) {
            return Err("suspended emitter identity changed".into());
        }
        if suspended.is_some() != enabled {
            return Ok(());
        }
        if !enabled && self.subsystems.active(key).is_none() {
            self.subsystems
                .adopt(
                    key,
                    EntityBinding {
                        root: emitter.id,
                        entities: vec![emitter.id],
                    },
                    region,
                )
                .map_err(|e| format!("{e:?}"))?;
        }
        self.subsystems
            .request(
                key,
                if enabled {
                    SubsystemOperation::Attach
                } else {
                    SubsystemOperation::Detach
                },
                generation,
                priority,
            )
            .map_err(|e| format!("{e:?}"))?;
        Ok(())
    }
    fn execute_audio(
        &mut self,
        world: &World,
        backend: &mut AudioSystem,
        token: SubsystemToken,
    ) -> Result<SubsystemCompletion<RegionId>, String> {
        let id = token.key.entity;
        let (node, region, generation) = self.audio_owner(id)?;
        if generation != token.owner_generation {
            return Err("stale audio owner".into());
        }
        let emitter = child_emitter(world, node)?;
        if self.living.residency.owner(emitter.id) != Some(region) {
            return Err("audio emitter region mismatch".into());
        }
        match token.operation {
            SubsystemOperation::Detach => {
                if self.suspended_audio.contains_key(&id) {
                    return Err("already suspended".into());
                }
                if self
                    .subsystems
                    .active(token.key)
                    .is_none_or(|a| a.binding.root != emitter.id)
                {
                    return Err("audio binding changed".into());
                }
                backend.detach_emitter(&emitter.name)?;
                self.suspended_audio.insert(id, emitter.id);
                Ok(SubsystemCompletion::Detached)
            }
            SubsystemOperation::Attach => {
                if self.suspended_audio.get(&id) != Some(&emitter.id) {
                    return Err("missing suspended emitter".into());
                }
                if !world.visible_in_editor(emitter.id) {
                    return Err("emitter not visible".into());
                }
                let frame = world.scene_emitter_frame(emitter);
                backend.attach_loop_emitter(&frame, &world.audio_buffers)?;
                self.suspended_audio.remove(&id);
                Ok(SubsystemCompletion::Attached {
                    binding: EntityBinding {
                        root: emitter.id,
                        entities: vec![emitter.id],
                    },
                    region,
                })
            }
        }
    }
    pub(super) fn validate_audio_node(&self, world: &World, id: AgentId) -> Result<(), String> {
        if let Some(emitter) = self.suspended_audio.get(&id) {
            let owner = self
                .living
                .runtime()
                .registry()
                .object(id)
                .ok_or("missing audio owner")?;
            if child_emitter(world, owner.payload().node_uid)?.id != *emitter {
                return Err("invalid suspended emitter identity".into());
            }
        }
        Ok(())
    }
    pub(super) fn validate_suspended_audio(&self, world: &World) -> Result<(), String> {
        let mut unique = BTreeSet::new();
        for (id, emitter) in &self.suspended_audio {
            let record = self
                .living
                .runtime()
                .registry()
                .object(*id)
                .ok_or("missing audio owner")?;
            if !record.lifecycle().existence().is_alive()
                || *emitter == 0
                || !unique.insert(*emitter)
            {
                return Err("invalid suspended audio owner".into());
            }
            if self.living.residency.loaded(record.payload().region) {
                self.validate_audio_node(world, *id)?;
                if self.living.residency.owner(*emitter) != Some(record.payload().region) {
                    return Err("suspended audio region mismatch".into());
                }
            } else {
                let dormant = self
                    .dormant
                    .get(&record.payload().region)
                    .ok_or("missing dormant audio region")?;
                let scene = crate::scene::SceneData::from_ges_str(&dormant.ges, &world.assets)?;
                let mut children = scene
                    .audio
                    .iter()
                    .filter(|e| e.parent == Some(record.payload().node_uid));
                if children
                    .next()
                    .is_none_or(|e| e.id != *emitter || !e.looping || e.name.is_empty())
                    || children.next().is_some()
                {
                    return Err("invalid dormant audio emitter".into());
                }
            }
        }
        Ok(())
    }
}
impl World {
    pub fn simulation_request_audio(
        &mut self,
        id: AgentId,
        enabled: bool,
        priority: i32,
    ) -> Result<(), String> {
        let mut s = self
            .alife_session
            .take()
            .ok_or("no Simulation LOD session")?;
        let result = s.request_audio(self, id, enabled, priority);
        self.alife_session = Some(s);
        result
    }
    pub fn simulation_audio_pending(&self, id: AgentId) -> bool {
        self.alife_session
            .as_ref()
            .is_some_and(|s| s.subsystems.pending(audio_key(id)).is_some())
    }
    pub fn simulation_audio_suspended(&self, id: AgentId) -> bool {
        self.alife_session
            .as_ref()
            .is_some_and(|s| s.suspended_audio.contains_key(&id))
    }
    pub(crate) fn scene_emitter_frame(&self, e: &AudioEmitter) -> EmitterFrame {
        EmitterFrame {
            name: e.name.clone(),
            buffer: e.buffer.clone(),
            pos: e.position(),
            gain: e.gain * self.project.audio.gain_of(&e.bus),
            pitch: e.pitch,
            looping: e.looping,
            reference_distance: e.reference_distance,
            max_distance: e.max_distance,
            send_reverb: e.send_reverb,
            send_echo: e.send_echo,
            occlusion: e.occlusion,
            trim: (0., 0.),
        }
    }
    /// Run at the audio owner-thread boundary, before building AudioFrame.
    /// No in-flight token survives this synchronous operation.
    pub fn simulation_process_audio(&mut self, backend: &mut AudioSystem) {
        let Some(mut s) = self.alife_session.take() else {
            backend.set_virtual_emitters(std::iter::empty());
            return;
        };
        let budget = std::mem::take(&mut s.audio_dispatch_budget);
        for token in s
            .subsystems
            .dispatch_where(budget, |k| k.channel == SimulationChannel::Audio)
        {
            let generation = s
                .living
                .runtime()
                .registry()
                .object(token.key.entity)
                .map_or(0, |r| r.generation());
            let result = match s.execute_audio(self, backend, token) {
                Ok(result) => result,
                Err(error) => {
                    log::warn!("Audio LOD {:?}: {error}", token.key);
                    SubsystemCompletion::FailedWithReason(error)
                }
            };
            if let Err(e) = s.subsystems.complete(token, generation, result) {
                log::error!("Audio LOD acknowledgement: {e:?}")
            }
        }
        backend.set_virtual_emitters(s.suspended_audio.values().filter_map(|id| {
            self.emitters
                .iter()
                .find(|e| e.id == *id)
                .map(|e| e.name.as_str())
        }));
        self.alife_session = Some(s);
    }
}
