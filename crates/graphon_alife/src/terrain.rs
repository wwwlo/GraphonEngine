//! Persistent Smart Terrain jobs. Slots are logical leases, never World entities.
use crate::{
    AgentId, AgentRecord, AssetUid, FactionId, RegionId, SimulationTick, TaskId, TerrainId,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerrainError {
    Duplicate,
    Missing,
    InvalidDefinition,
    Unavailable,
    Full,
    NotOwner,
    Expired,
    Exhausted,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerrainJob {
    pub id: TaskId,
    pub action: AssetUid,
    pub capacity: u32,
    pub priority: i32,
    #[serde(default)]
    pub archetypes: BTreeSet<AssetUid>,
    #[serde(default)]
    pub factions: BTreeSet<FactionId>,
    #[serde(default)]
    pub opens_at: u64,
    #[serde(default)]
    pub closes_at: u64,
    #[serde(default = "default_max_threat")]
    pub max_threat: f32,
}
fn default_max_threat() -> f32 {
    1.0
}
impl TerrainJob {
    pub fn valid(&self, day_ticks: u64) -> bool {
        self.capacity > 0
            && self.max_threat.is_finite()
            && (0.0..=1.0).contains(&self.max_threat)
            && self.opens_at < day_ticks
            && self.closes_at < day_ticks
    }
    fn available(
        &self,
        agent: &AgentRecord,
        tick: SimulationTick,
        day_ticks: u64,
        threat: f32,
    ) -> bool {
        let hour = tick.get() % day_ticks;
        let open = if self.opens_at == self.closes_at {
            true
        } else if self.opens_at < self.closes_at {
            hour >= self.opens_at && hour < self.closes_at
        } else {
            hour >= self.opens_at || hour < self.closes_at
        };
        open && threat <= self.max_threat
            && (self.archetypes.is_empty() || self.archetypes.contains(&agent.archetype))
            && (self.factions.is_empty()
                || agent.faction.is_some_and(|id| self.factions.contains(&id)))
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SmartTerrain {
    pub id: TerrainId,
    pub region: RegionId,
    pub entrance: [f32; 3],
    pub exit: [f32; 3],
    pub jobs: Vec<TerrainJob>,
}
impl SmartTerrain {
    pub fn valid(&self, day_ticks: u64) -> bool {
        self.entrance
            .iter()
            .chain(self.exit.iter())
            .all(|n| n.is_finite())
            && !self.jobs.is_empty()
            && self.jobs.iter().all(|job| job.valid(day_ticks))
            && self
                .jobs
                .iter()
                .map(|job| job.id)
                .collect::<BTreeSet<_>>()
                .len()
                == self.jobs.len()
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobLease {
    pub agent: AgentId,
    pub terrain: TerrainId,
    pub job: TaskId,
    pub generation: u64,
    pub expires: SimulationTick,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TerrainCheckpoint {
    pub day_ticks: u64,
    pub definitions: Vec<SmartTerrain>,
    pub leases: Vec<JobLease>,
    pub next_generation: u64,
}
#[derive(Clone, Debug, Default)]
pub struct TerrainSystem {
    day_ticks: u64,
    definitions: BTreeMap<TerrainId, SmartTerrain>,
    leases: BTreeMap<AgentId, JobLease>,
    next_generation: u64,
}
impl TerrainSystem {
    pub fn new(day_ticks: u64) -> Result<Self, TerrainError> {
        if day_ticks == 0 {
            return Err(TerrainError::InvalidDefinition);
        }
        Ok(Self {
            day_ticks,
            next_generation: 1,
            ..Self::default()
        })
    }
    pub fn define(&mut self, terrain: SmartTerrain) -> Result<(), TerrainError> {
        if !terrain.valid(self.day_ticks) {
            return Err(TerrainError::InvalidDefinition);
        }
        if self.definitions.contains_key(&terrain.id) {
            return Err(TerrainError::Duplicate);
        }
        self.definitions.insert(terrain.id, terrain);
        Ok(())
    }
    pub fn get(&self, id: TerrainId) -> Option<&SmartTerrain> {
        self.definitions.get(&id)
    }
    pub fn definitions(&self) -> impl Iterator<Item = &SmartTerrain> {
        self.definitions.values()
    }
    pub fn lease(&self, agent: AgentId) -> Option<JobLease> {
        self.leases.get(&agent).copied()
    }
    fn job(&self, terrain: TerrainId, job: TaskId) -> Option<(&SmartTerrain, &TerrainJob)> {
        let t = self.definitions.get(&terrain)?;
        Some((t, t.jobs.iter().find(|j| j.id == job)?))
    }
    pub fn offers(
        &self,
        agent: &AgentRecord,
        tick: SimulationTick,
        threat: f32,
    ) -> Vec<(TerrainId, TaskId, i32)> {
        if !agent.is_alive() || !threat.is_finite() || !(0.0..=1.0).contains(&threat) {
            return Vec::new();
        }
        let mut jobs = Vec::new();
        for terrain in self
            .definitions
            .values()
            .filter(|t| t.region == agent.region)
        {
            for job in &terrain.jobs {
                if !job.available(agent, tick, self.day_ticks, threat) {
                    continue;
                }
                let occupied = self
                    .leases
                    .values()
                    .filter(|lease| {
                        lease.terrain == terrain.id
                            && lease.job == job.id
                            && lease.expires > tick
                            && lease.agent != agent.id
                    })
                    .count();
                if occupied < job.capacity as usize {
                    jobs.push((terrain.id, job.id, job.priority));
                }
            }
        }
        jobs.sort_by_key(|(terrain, job, priority)| (std::cmp::Reverse(*priority), *terrain, *job));
        jobs
    }
    pub fn claim(
        &mut self,
        agent: &AgentRecord,
        terrain: TerrainId,
        job: TaskId,
        now: SimulationTick,
        ttl: u64,
        threat: f32,
    ) -> Result<JobLease, TerrainError> {
        if ttl == 0 {
            return Err(TerrainError::InvalidDefinition);
        }
        let expires =
            SimulationTick::new(now.get().checked_add(ttl).ok_or(TerrainError::Exhausted)?);
        if self.leases.get(&agent.id).is_some_and(|lease| {
            lease.expires > now && (lease.terrain != terrain || lease.job != job)
        }) {
            return Err(TerrainError::Unavailable);
        }
        let (def, job_def) = self.job(terrain, job).ok_or(TerrainError::Missing)?;
        if !Self::eligible_owner(def, job_def, agent)
            || !threat.is_finite()
            || !(0.0..=1.0).contains(&threat)
            || !job_def.available(agent, now, self.day_ticks, threat)
        {
            return Err(TerrainError::Unavailable);
        }
        let taken = self
            .leases
            .values()
            .filter(|lease| {
                lease.terrain == terrain
                    && lease.job == job
                    && lease.expires > now
                    && lease.agent != agent.id
            })
            .count();
        if taken >= job_def.capacity as usize {
            return Err(TerrainError::Full);
        }
        let generation = self.next_generation;
        self.next_generation = generation.checked_add(1).ok_or(TerrainError::Exhausted)?;
        let lease = JobLease {
            agent: agent.id,
            terrain,
            job,
            generation,
            expires,
        };
        self.leases.insert(agent.id, lease);
        Ok(lease)
    }
    pub fn renew(
        &mut self,
        lease: JobLease,
        now: SimulationTick,
        ttl: u64,
    ) -> Result<JobLease, TerrainError> {
        if ttl == 0 {
            return Err(TerrainError::InvalidDefinition);
        }
        if self.leases.get(&lease.agent) != Some(&lease) {
            return Err(TerrainError::NotOwner);
        }
        if lease.expires <= now {
            return Err(TerrainError::Expired);
        }
        let expires =
            SimulationTick::new(now.get().checked_add(ttl).ok_or(TerrainError::Exhausted)?);
        let renewed = JobLease { expires, ..lease };
        self.leases.insert(lease.agent, renewed);
        Ok(renewed)
    }
    pub fn release(&mut self, lease: JobLease) -> Result<(), TerrainError> {
        if self.leases.get(&lease.agent) != Some(&lease) {
            return Err(TerrainError::NotOwner);
        }
        self.leases.remove(&lease.agent);
        Ok(())
    }
    pub fn reap(
        &mut self,
        now: SimulationTick,
        mut live: impl FnMut(AgentId) -> bool,
    ) -> Vec<JobLease> {
        let expired: Vec<_> = self
            .leases
            .values()
            .filter(|lease| lease.expires <= now || !live(lease.agent))
            .copied()
            .collect();
        for lease in &expired {
            self.leases.remove(&lease.agent);
        }
        expired
    }
    /// Structural eligibility is shared by live validation and restore.
    /// Schedule and threat constrain admission, not an already granted lease.
    fn eligible_owner(def: &SmartTerrain, job: &TerrainJob, agent: &AgentRecord) -> bool {
        agent.is_alive()
            && agent.region == def.region
            && (job.archetypes.is_empty() || job.archetypes.contains(&agent.archetype))
            && (job.factions.is_empty()
                || agent.faction.is_some_and(|id| job.factions.contains(&id)))
    }
    pub fn lease_valid(&self, lease: JobLease, agent: &AgentRecord, now: SimulationTick) -> bool {
        lease.agent == agent.id
            && self.leases.get(&agent.id) == Some(&lease)
            && lease.expires > now
            && self
                .job(lease.terrain, lease.job)
                .is_some_and(|(def, job)| Self::eligible_owner(def, job, agent))
    }
    /// Reconcile actual owner eligibility, regardless of decision cadence.
    pub fn reap_invalid(
        &mut self,
        now: SimulationTick,
        registry: &crate::AgentRegistry,
    ) -> Vec<JobLease> {
        let invalid: Vec<_> = self
            .leases
            .values()
            .copied()
            .filter(|lease| {
                registry
                    .get(lease.agent)
                    .is_none_or(|agent| !self.lease_valid(*lease, agent, now))
            })
            .collect();
        for lease in &invalid {
            self.leases.remove(&lease.agent);
        }
        invalid
    }
    pub fn checkpoint(&self) -> TerrainCheckpoint {
        TerrainCheckpoint {
            day_ticks: self.day_ticks,
            definitions: self.definitions.values().cloned().collect(),
            leases: self.leases.values().copied().collect(),
            next_generation: self.next_generation,
        }
    }
    pub fn restore(
        saved: TerrainCheckpoint,
        agents: impl Fn(AgentId) -> Option<AgentRecord>,
        now: SimulationTick,
    ) -> Result<Self, TerrainError> {
        let mut system = Self::new(saved.day_ticks)?;
        for def in saved.definitions {
            system.define(def)?;
        }
        let mut occupied = BTreeMap::<(TerrainId, TaskId), usize>::new();
        for lease in saved.leases {
            let agent = agents(lease.agent).ok_or(TerrainError::Unavailable)?;
            let (def, job) = system
                .job(lease.terrain, lease.job)
                .ok_or(TerrainError::Missing)?;
            if lease.generation == 0
                || lease.generation >= saved.next_generation
                || lease.expires <= now
                || !Self::eligible_owner(def, job, &agent)
            {
                return Err(TerrainError::Unavailable);
            }
            let count = occupied.entry((lease.terrain, lease.job)).or_default();
            *count += 1;
            if *count > job.capacity as usize || system.leases.insert(lease.agent, lease).is_some()
            {
                return Err(TerrainError::Full);
            }
        }
        system.next_generation = saved.next_generation.max(1);
        Ok(system)
    }
}
