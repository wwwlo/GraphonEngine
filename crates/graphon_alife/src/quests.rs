//! Quest ownership and protections are policy, not mutable actor knowledge.
//! Hard constraints block strategic systems; soft constraints affect priorities.
use crate::{
    AgentId, AgentRecord, AssetUid, ClaimKey, ItemInstanceId, RegionId, SimulationTick,
    SmartObjectId, TaskId, TerrainId,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum QuestConstraint {
    Protect(AgentId),
    Stay(AgentId, RegionId),
    NoCombat(AgentId),
    ReserveItem(ItemInstanceId),
    ReserveClaim(ClaimKey),
    LockSchedule(AgentId),
    RequirePlayerCompletion,
    ReserveTerrain(TerrainId, TaskId),
    ReserveObject(SmartObjectId),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConstraintStrength {
    Hard,
    Soft,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuestLeaseSeed {
    pub quest: AssetUid,
    pub owner: AgentId,
    pub constraint: QuestConstraint,
    pub strength: ConstraintStrength,
    pub priority: i32,
    pub ttl_ticks: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConstraintLease {
    pub quest: AssetUid,
    pub owner: AgentId,
    pub constraint: QuestConstraint,
    pub strength: ConstraintStrength,
    pub priority: i32,
    pub expires: SimulationTick,
    pub generation: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaseToken {
    pub quest: AssetUid,
    pub generation: u64,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QuestError {
    Duplicate,
    Conflict,
    Expired,
    Invalid,
    Stale,
    Exhausted,
    Protected,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConstraintDiagnostic {
    pub agent: Option<AgentId>,
    pub constraint: QuestConstraint,
    pub blocked_by: AssetUid,
    pub conflicting_quest: AssetUid,
    pub priority: i32,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestTask {
    pub id: TaskId,
    pub origin: AssetUid,
    pub goal: AssetUid,
    pub assigned: Option<AgentId>,
    pub destination: RegionId,
    pub created: SimulationTick,
    pub deadline: SimulationTick,
    pub required: Vec<QuestConstraint>,
    pub alternatives: Vec<AssetUid>,
    #[serde(default)]
    pub player_only: bool,
    #[serde(default)]
    pub finished: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestCheckpoint {
    pub leases: Vec<ConstraintLease>,
    pub tasks: Vec<QuestTask>,
    pub next_generation: u64,
    pub next_task: u64,
    #[serde(default)]
    pub authorized_player: BTreeSet<AgentId>,
}
impl Default for QuestCheckpoint {
    fn default() -> Self {
        Self {
            leases: Vec::new(),
            tasks: Vec::new(),
            next_generation: 1,
            next_task: 1,
            authorized_player: BTreeSet::new(),
        }
    }
}
#[derive(Default)]
pub struct QuestSystem {
    leases: BTreeMap<(AssetUid, u64), ConstraintLease>,
    tasks: BTreeMap<TaskId, QuestTask>,
    next_generation: u64,
    next_task: u64,
    authorized_player: BTreeSet<AgentId>,
    diagnostics: Vec<ConstraintDiagnostic>,
}
impl QuestSystem {
    pub fn new() -> Self {
        Self {
            next_generation: 1,
            next_task: 1,
            ..Self::default()
        }
    }
    fn opposite(a: QuestConstraint, b: QuestConstraint) -> bool {
        match (a, b) {
            (QuestConstraint::Stay(x, r1), QuestConstraint::Stay(y, r2)) => x == y && r1 != r2,
            (QuestConstraint::ReserveItem(x), QuestConstraint::ReserveItem(y)) => x == y,
            (QuestConstraint::ReserveClaim(x), QuestConstraint::ReserveClaim(y)) => x == y,
            (QuestConstraint::ReserveTerrain(x, a), QuestConstraint::ReserveTerrain(y, b)) => {
                x == y && a == b
            }
            (QuestConstraint::ReserveObject(x), QuestConstraint::ReserveObject(y)) => x == y,
            (QuestConstraint::LockSchedule(x), QuestConstraint::LockSchedule(y)) => x == y,
            _ => false,
        }
    }
    pub fn claim(
        &mut self,
        quest: AssetUid,
        owner: AgentId,
        constraint: QuestConstraint,
        strength: ConstraintStrength,
        priority: i32,
        now: SimulationTick,
        ttl: u64,
    ) -> Result<LeaseToken, QuestError> {
        if ttl == 0 {
            return Err(QuestError::Invalid);
        }
        let expires = SimulationTick::new(now.get().checked_add(ttl).ok_or(QuestError::Exhausted)?);
        self.diagnostics.clear();
        let mut superseded = Vec::new();
        for (&key, other) in self
            .leases
            .iter()
            .filter(|(_, l)| l.expires > now && l.quest != quest)
        {
            if Self::opposite(constraint, other.constraint)
                && strength == ConstraintStrength::Hard
                && other.strength == ConstraintStrength::Hard
            {
                self.diagnostics.push(ConstraintDiagnostic {
                    agent: Some(owner),
                    constraint,
                    blocked_by: other.quest,
                    conflicting_quest: quest,
                    priority: other.priority,
                });
                if priority > other.priority {
                    superseded.push(key);
                } else {
                    return Err(QuestError::Conflict);
                }
            }
        }
        for key in superseded {
            self.leases.remove(&key);
        }
        let generation = self.next_generation;
        let next_generation = generation.checked_add(1).ok_or(QuestError::Exhausted)?;
        self.next_generation = next_generation;
        let lease = ConstraintLease {
            quest,
            owner,
            constraint,
            strength,
            priority,
            expires,
            generation,
        };
        self.leases.insert((quest, generation), lease);
        Ok(LeaseToken { quest, generation })
    }
    pub fn release(&mut self, token: LeaseToken) -> Result<(), QuestError> {
        self.leases
            .remove(&(token.quest, token.generation))
            .map(|_| ())
            .ok_or(QuestError::Stale)
    }
    pub fn release_quest(&mut self, quest: AssetUid) {
        self.leases.retain(|(id, _), _| *id != quest);
    }
    pub fn expire(&mut self, now: SimulationTick) {
        self.leases.retain(|_, lease| lease.expires > now);
    }
    pub fn leases(&self) -> impl Iterator<Item = &ConstraintLease> {
        self.leases.values()
    }
    pub fn diagnostics(&self) -> &[ConstraintDiagnostic] {
        &self.diagnostics
    }
    pub fn protects(&self, id: AgentId, now: SimulationTick) -> bool {
        self.leases.values().any(|l| {
            l.strength == ConstraintStrength::Hard
                && l.expires > now
                && l.constraint == QuestConstraint::Protect(id)
        })
    }
    pub fn forbids_combat(&self, id: AgentId, now: SimulationTick) -> bool {
        self.protects(id, now)
            || self.leases.values().any(|l| {
                l.strength == ConstraintStrength::Hard
                    && l.expires > now
                    && l.constraint == QuestConstraint::NoCombat(id)
            })
    }
    pub fn allowed_region(&self, id: AgentId, region: RegionId, now: SimulationTick) -> bool {
        self.leases
            .values()
            .filter(|l| l.strength == ConstraintStrength::Hard && l.expires > now)
            .all(|l| {
                !matches!(l.constraint,QuestConstraint::Stay(agent,locked)
                if agent==id && locked!=region)
            })
    }
    pub fn schedule_locked(&self, id: AgentId, now: SimulationTick) -> bool {
        self.leases.values().any(|l| {
            l.strength == ConstraintStrength::Hard
                && l.expires > now
                && l.constraint == QuestConstraint::LockSchedule(id)
        })
    }
    pub fn claim_reserved(&self, claim: ClaimKey, owner: AgentId, now: SimulationTick) -> bool {
        self.leases.values().any(|lease| {
            lease.expires > now
                && lease.strength == ConstraintStrength::Hard
                && lease.owner != owner
                && matches!(lease.constraint,
                QuestConstraint::ReserveClaim(key) if key==claim)
                || lease.expires > now
                    && lease.strength == ConstraintStrength::Hard
                    && lease.owner != owner
                    && matches!(lease.constraint,
                    QuestConstraint::ReserveObject(object) if object==claim.object)
        })
    }
    pub fn terrain_reserved(
        &self,
        terrain: TerrainId,
        job: TaskId,
        owner: AgentId,
        now: SimulationTick,
    ) -> bool {
        self.leases.values().any(|lease| {
            lease.expires > now
                && lease.strength == ConstraintStrength::Hard
                && lease.owner != owner
                && lease.constraint == QuestConstraint::ReserveTerrain(terrain, job)
        })
    }
    pub fn item_reserved(&self, item: ItemInstanceId, owner: AgentId, now: SimulationTick) -> bool {
        self.leases.values().any(|l| {
            l.strength == ConstraintStrength::Hard
                && l.expires > now
                && l.owner != owner
                && l.constraint == QuestConstraint::ReserveItem(item)
        })
    }
    pub fn soft_penalty(&self, id: AgentId, region: RegionId, now: SimulationTick) -> u32 {
        self.leases.values().filter(|l|l.strength==ConstraintStrength::Soft && l.expires>now
            && matches!(l.constraint,QuestConstraint::Stay(agent,locked) if agent==id&&locked!=region))
            .map(|l|l.priority.max(0) as u32).sum()
    }
    pub fn is_player_authorized(&self, id: AgentId) -> bool {
        self.authorized_player.contains(&id)
    }
    pub fn authorize_player(&mut self, id: AgentId, authorized: bool) {
        if authorized {
            self.authorized_player.insert(id);
        } else {
            self.authorized_player.remove(&id);
        }
    }
    pub fn add_task(
        &mut self,
        origin: AssetUid,
        goal: AssetUid,
        assigned: Option<AgentId>,
        destination: RegionId,
        now: SimulationTick,
        ttl: u64,
        alternatives: Vec<AssetUid>,
        required: Vec<QuestConstraint>,
        player_only: bool,
    ) -> Result<TaskId, QuestError> {
        if ttl == 0 {
            return Err(QuestError::Invalid);
        }
        let deadline =
            SimulationTick::new(now.get().checked_add(ttl).ok_or(QuestError::Exhausted)?);
        let id = TaskId::new(self.next_task).map_err(|_| QuestError::Exhausted)?;
        self.next_task = self.next_task.checked_add(1).ok_or(QuestError::Exhausted)?;
        self.tasks.insert(
            id,
            QuestTask {
                id,
                origin,
                goal,
                assigned,
                destination,
                created: now,
                deadline,
                alternatives,
                required,
                player_only,
                finished: false,
            },
        );
        Ok(id)
    }
    pub fn generate_from_shortage(
        &mut self,
        origin: AssetUid,
        goal: AssetUid,
        region: RegionId,
        assigned: Option<AgentId>,
        now: SimulationTick,
        ttl: u64,
        alternatives: Vec<AssetUid>,
    ) -> Result<Option<TaskId>, QuestError> {
        if self
            .tasks
            .values()
            .any(|t| !t.finished && t.origin == origin && t.goal == goal && t.destination == region)
        {
            return Ok(None);
        }
        self.add_task(
            origin,
            goal,
            assigned,
            region,
            now,
            ttl,
            alternatives,
            Vec::new(),
            false,
        )
        .map(Some)
    }
    /// Failed optional jobs emit an explicitly authored alternative; mandatory
    /// quests never silently complete and never fall back without an asset UID.
    pub fn resolve_deadlines(&mut self, now: SimulationTick) -> Vec<(TaskId, Option<TaskId>)> {
        let expired = self.fail_expired(now);
        let mut results = Vec::new();
        for task in expired {
            let fallback = task.alternatives.first().copied().and_then(|goal| {
                self.add_task(
                    task.origin,
                    goal,
                    task.assigned,
                    task.destination,
                    now,
                    100,
                    task.alternatives.iter().skip(1).copied().collect(),
                    task.required.clone(),
                    task.player_only,
                )
                .ok()
            });
            results.push((task.id, fallback));
        }
        results
    }
    pub fn finish_task(
        &mut self,
        id: TaskId,
        actor: AgentId,
        player: bool,
    ) -> Result<(), QuestError> {
        let task = self.tasks.get_mut(&id).ok_or(QuestError::Stale)?;
        if task.finished
            || task.assigned.is_some_and(|assigned| assigned != actor)
            || task.player_only && (!player || !self.authorized_player.contains(&actor))
        {
            return Err(QuestError::Protected);
        }
        if self.leases.values().any(|lease| {
            lease.quest == task.origin
                && lease.constraint == QuestConstraint::RequirePlayerCompletion
        }) && (!player || !self.authorized_player.contains(&actor))
        {
            return Err(QuestError::Protected);
        }
        task.finished = true;
        Ok(())
    }
    pub fn tasks(&self) -> impl Iterator<Item = &QuestTask> {
        self.tasks.values()
    }
    pub fn fail_expired(&mut self, now: SimulationTick) -> Vec<QuestTask> {
        let mut failed = Vec::new();
        self.tasks.retain(|_, task| {
            if !task.finished && now >= task.deadline {
                failed.push(task.clone());
                false
            } else {
                true
            }
        });
        failed
    }
    pub fn audit_actor(&self, agent: &AgentRecord, now: SimulationTick) -> Vec<QuestConstraint> {
        self.leases
            .values()
            .filter(|l| l.strength == ConstraintStrength::Hard && l.expires > now)
            .filter_map(|l| match l.constraint {
                QuestConstraint::Stay(id, region) if id == agent.id && agent.region != region => {
                    Some(l.constraint)
                }
                QuestConstraint::Protect(id) if id == agent.id && !agent.is_alive() => {
                    Some(l.constraint)
                }
                _ => None,
            })
            .collect()
    }
    pub fn checkpoint(&self) -> QuestCheckpoint {
        QuestCheckpoint {
            leases: self.leases.values().cloned().collect(),
            tasks: self.tasks.values().cloned().collect(),
            next_generation: self.next_generation,
            next_task: self.next_task,
            authorized_player: self.authorized_player.clone(),
        }
    }
    pub fn restore(saved: QuestCheckpoint, now: SimulationTick) -> Result<Self, QuestError> {
        let mut q = Self::new();
        if saved.next_generation == 0 || saved.next_task == 0 {
            return Err(QuestError::Invalid);
        }
        q.next_generation = saved.next_generation;
        q.next_task = saved.next_task;
        q.authorized_player = saved.authorized_player;
        for lease in saved.leases {
            if lease.generation == 0
                || lease.generation >= q.next_generation
                || lease.expires <= now
                || q.leases
                    .insert((lease.quest, lease.generation), lease)
                    .is_some()
            {
                return Err(QuestError::Invalid);
            }
        }
        for task in saved.tasks {
            if task.id.get() >= q.next_task
                || task.deadline < now && !task.finished
                || q.tasks.insert(task.id, task).is_some()
            {
                return Err(QuestError::Invalid);
            }
        }
        Ok(q)
    }
}
