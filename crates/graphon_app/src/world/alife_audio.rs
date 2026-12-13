//! Owner-thread audio representation for a single authored looping child.
use super::*;
use graphon_audio::{AudioSystem, EmitterFrame};
use graphon_simulation::{SubsystemCompletion, SubsystemKey, SubsystemOperation, SubsystemToken};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SuspendedLoopClock {
    pub buffer: String,
    pub cursor: f64,
    pub rate: u32,
    pub frames: u64,
    #[serde(skip)]
    pub(super) restore: bool,
}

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
impl SimulationSession {
    fn audio_owner(&self, id: AgentId) -> Result<(u64, RegionId, u64), String> {
        self.living
            .system
            .resident_object(id)
            .map_err(|e| format!("invalid audio owner: {e:?}"))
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
        if self.living.system.residency.owner(emitter.id) != Some(region) {
            return Err("audio emitter region mismatch".into());
        }
        let key = audio_key(id);
        if self.living.system.subsystems.pending(key).is_some() {
            return Err("audio transition pending".into());
        }
        let suspended = self.suspended_audio.get(&id);
        if suspended.is_some_and(|e| *e != emitter.id) {
            return Err("suspended emitter identity changed".into());
        }
        if suspended.is_some() != enabled {
            return Ok(());
        }
        if !enabled && self.living.system.subsystems.active(key).is_none() {
            self.living
                .system
                .subsystems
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
        self.living
            .system
            .request_representation(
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
        if self.living.system.residency.owner(emitter.id) != Some(region) {
            return Err("audio emitter region mismatch".into());
        }
        match token.operation {
            SubsystemOperation::Detach => {
                if self.suspended_audio.contains_key(&id) {
                    return Err("already suspended".into());
                }
                if self
                    .living
                    .system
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
                if self
                    .suspended_loop_clocks
                    .get(&id)
                    .is_some_and(|clock| clock.restore)
                {
                    return Err("loop cursor not restored".into());
                }
                if !world.visible_in_editor(emitter.id) {
                    return Err("emitter not visible".into());
                }
                let frame = world.scene_emitter_frame(emitter);
                backend.attach_loop_emitter(&frame, &world.audio_buffers)?;
                self.suspended_audio.remove(&id);
                self.suspended_loop_clocks.remove(&id);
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
                .system
                .entities()
                .object(id)
                .ok_or("missing audio owner")?;
            let child = child_emitter(world, owner.payload().node_uid)?;
            if child.id != *emitter
                || self
                    .suspended_loop_clocks
                    .get(&id)
                    .is_some_and(|clock| clock.buffer != child.buffer)
            {
                return Err("invalid suspended emitter identity".into());
            }
        }
        Ok(())
    }
    pub(super) fn validate_suspended_audio(&self, world: &World) -> Result<(), String> {
        for (id, clock) in &self.suspended_loop_clocks {
            if !self.suspended_audio.contains_key(id)
                || clock.rate == 0
                || clock.frames == 0
                || !clock.cursor.is_finite()
                || !(0.0..clock.frames as f64).contains(&clock.cursor)
            {
                return Err("invalid suspended audio clock".into());
            }
        }
        let mut unique = BTreeSet::new();
        for (id, emitter) in &self.suspended_audio {
            let record = self
                .living
                .system
                .entities()
                .object(*id)
                .ok_or("missing audio owner")?;
            if !record.lifecycle().existence().is_alive()
                || *emitter == 0
                || !unique.insert(*emitter)
            {
                return Err("invalid suspended audio owner".into());
            }
            if self.living.system.residency.loaded(record.payload().region) {
                self.validate_audio_node(world, *id)?;
                if self.living.system.residency.owner(*emitter) != Some(record.payload().region) {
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
                if children.next().is_none_or(|e| {
                    e.id != *emitter
                        || !e.looping
                        || e.name.is_empty()
                        || self
                            .suspended_loop_clocks
                            .get(id)
                            .is_some_and(|clock| clock.buffer != e.buffer)
                }) || children.next().is_some()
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
            .simulation_session
            .take()
            .ok_or("no Simulation LOD session")?;
        let result = s.request_audio(self, id, enabled, priority);
        self.simulation_session = Some(s);
        result
    }
    pub fn simulation_audio_pending(&self, id: AgentId) -> bool {
        self.simulation_session
            .as_ref()
            .is_some_and(|s| s.living.system.subsystems.pending(audio_key(id)).is_some())
    }
    pub fn simulation_audio_suspended(&self, id: AgentId) -> bool {
        self.simulation_session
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
    /// Sample only virtualized authored loops after the audio owner advances.
    pub fn simulation_capture_loop_clocks(&mut self, backend: &AudioSystem) {
        let Some(s) = &mut self.simulation_session else {
            return;
        };
        for (&id, emitter) in &s.suspended_audio {
            let Some(e) = self.emitters.iter().find(|e| e.id == *emitter) else {
                continue;
            };
            let Some((cursor, rate, frames)) = backend.loop_progress(&e.name, &e.buffer) else {
                continue;
            };
            let clock = s
                .suspended_loop_clocks
                .entry(id)
                .or_insert_with(|| SuspendedLoopClock {
                    buffer: e.buffer.clone(),
                    cursor,
                    rate,
                    frames,
                    restore: false,
                });
            if !clock.restore {
                if clock.buffer != e.buffer {
                    clock.buffer.clone_from(&e.buffer);
                }
                (clock.cursor, clock.rate, clock.frames) = (cursor, rate, frames);
            }
        }
    }

    /// Run at the audio owner-thread boundary, before building AudioFrame.
    /// No in-flight token survives this synchronous operation.
    pub fn simulation_process_audio(&mut self, backend: &mut AudioSystem) {
        let Some(mut s) = self.simulation_session.take() else {
            backend.set_virtual_emitters(std::iter::empty());
            return;
        };
        for (id, clock) in &mut s.suspended_loop_clocks {
            let Some(emitter) = s.suspended_audio.get(id) else {
                continue;
            };
            let Some(e) = self.emitters.iter().find(|e| e.id == *emitter) else {
                clock.restore = true;
                continue;
            };
            if clock.restore && e.buffer == clock.buffer {
                match backend.restore_loop_progress(
                    self.scene_emitter_frame(e),
                    &self.audio_buffers,
                    clock.cursor,
                    clock.rate,
                    clock.frames,
                ) {
                    Ok(()) => clock.restore = false,
                    Err(error) => log::warn!("Audio loop restore {id:?}: {error}"),
                }
            }
        }
        let budget = std::mem::take(&mut s.audio_dispatch_budget);
        for token in s
            .living
            .system
            .subsystems
            .dispatch_where(budget, |k| k.channel == SimulationChannel::Audio)
        {
            let result = match s.execute_audio(self, backend, token) {
                Ok(result) => result,
                Err(error) => {
                    log::warn!("Audio LOD {:?}: {error}", token.key);
                    SubsystemCompletion::FailedWithReason(error)
                }
            };
            if let Err(e) = s.living.system.complete_representation(token, result) {
                log::error!("Audio LOD acknowledgement: {e:?}")
            }
        }
        backend.set_virtual_emitters(s.suspended_audio.values().filter_map(|id| {
            self.emitters
                .iter()
                .find(|e| e.id == *id)
                .map(|e| e.name.as_str())
        }));
        self.simulation_session = Some(s);
    }
}
