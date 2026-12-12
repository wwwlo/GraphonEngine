//! Typed asynchronous action handoff to existing Behavior .geb runtime.
use crate::{AssetUid, ClaimKey, PersistentEntityId as AgentId, SimulationTick, TaskId};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ActionToken {
    pub agent: AgentId,
    pub generation: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActionExecution {
    Online,
    Offline,
}
impl ActionExecution {
    pub fn from_lod(materialized: bool, lod: crate::SimulationLod) -> Self {
        if materialized && lod.online() {
            Self::Online
        } else {
            Self::Offline
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActionStatus {
    Pending,
    Active,
    Completed,
    Failed,
    Cancelled,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionTicket {
    pub token: ActionToken,
    /// Stable invocation ID; generation is the replaceable execution lease.
    #[serde(default)]
    pub work_id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress_tick: Option<SimulationTick>,
    pub action: AssetUid,
    pub goal: Option<AssetUid>,
    pub task: Option<TaskId>,
    pub claim: Option<ClaimKey>,
    pub execution: ActionExecution,
    pub status: ActionStatus,
    pub due: SimulationTick,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActionFailure {
    Timeout,
    Preconditions,
    ClaimLost,
    PathBlocked,
    Interrupted,
    Backend,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum BehaviorEvent {
    Requested(ActionTicket),
    Materialized(AgentId),
    Dematerialized(AgentId),
    Completed(ActionToken),
    Failed(ActionToken, ActionFailure),
    Cancelled(ActionToken),
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActionBridgeError {
    Stale,
    Busy,
    Invalid,
    Overflow,
    OnlineRequired,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BehaviorCheckpoint {
    pub next_generation: u64,
    pub tickets: Vec<ActionTicket>,
}
#[derive(Default)]
pub struct BehaviorBridge {
    next_generation: u64,
    tickets: BTreeMap<AgentId, ActionTicket>,
    events: VecDeque<BehaviorEvent>,
}
impl BehaviorBridge {
    pub fn request(
        &mut self,
        agent: AgentId,
        action: AssetUid,
        goal: Option<AssetUid>,
        task: Option<TaskId>,
        claim: Option<ClaimKey>,
        execution: ActionExecution,
        now: SimulationTick,
        timeout: u64,
    ) -> Result<ActionToken, ActionBridgeError> {
        if timeout == 0 {
            return Err(ActionBridgeError::Invalid);
        }
        let due = SimulationTick::new(
            now.get()
                .checked_add(timeout)
                .ok_or(ActionBridgeError::Overflow)?,
        );
        if let Some(ticket) = self.tickets.get(&agent) {
            if matches!(ticket.status, ActionStatus::Pending | ActionStatus::Active) {
                if ticket.action == action
                    && ticket.goal == goal
                    && ticket.execution == execution
                    && ticket.task == task
                    && ticket.claim == claim
                {
                    return Ok(ticket.token);
                }
                return Err(ActionBridgeError::Busy);
            }
        }
        let generation = self
            .next_generation
            .checked_add(1)
            .ok_or(ActionBridgeError::Overflow)?;
        self.next_generation = generation;
        let token = ActionToken { agent, generation };
        let ticket = ActionTicket {
            token,
            work_id: generation,
            progress_tick: None,
            action,
            goal,
            task,
            claim,
            execution,
            status: ActionStatus::Pending,
            due,
        };
        self.tickets.insert(agent, ticket.clone());
        self.events.push_back(BehaviorEvent::Requested(ticket));
        Ok(token)
    }
    pub fn ticket(&self, agent: AgentId) -> Option<&ActionTicket> {
        self.tickets.get(&agent)
    }
    pub fn active(&self, agent: AgentId) -> Option<&ActionTicket> {
        self.ticket(agent).filter(|t| t.is_running())
    }
    pub fn accepts(
        &self,
        token: ActionToken,
        execution: ActionExecution,
        now: SimulationTick,
    ) -> bool {
        self.active(token.agent)
            .is_some_and(|t| t.token == token && t.execution == execution && now < t.due)
    }
    pub fn start(
        &mut self,
        token: ActionToken,
        now: SimulationTick,
    ) -> Result<(), ActionBridgeError> {
        let t = self
            .tickets
            .get_mut(&token.agent)
            .ok_or(ActionBridgeError::Stale)?;
        if t.token != token || t.status != ActionStatus::Pending || now >= t.due {
            return Err(ActionBridgeError::Stale);
        }
        t.status = ActionStatus::Active;
        t.progress_tick = Some(now);
        Ok(())
    }
    pub fn mark_progress(
        &mut self,
        token: ActionToken,
        now: SimulationTick,
    ) -> Result<(), ActionBridgeError> {
        let t = self
            .tickets
            .get_mut(&token.agent)
            .ok_or(ActionBridgeError::Stale)?;
        if t.token != token
            || !t.is_running()
            || now >= t.due
            || t.progress_tick.is_some_and(|p| p > now)
        {
            return Err(ActionBridgeError::Stale);
        }
        t.status = ActionStatus::Active;
        t.progress_tick = Some(now);
        Ok(())
    }
    pub fn complete(
        &mut self,
        token: ActionToken,
        now: SimulationTick,
    ) -> Result<(), ActionBridgeError> {
        let t = self
            .tickets
            .get_mut(&token.agent)
            .ok_or(ActionBridgeError::Stale)?;
        if t.token != token
            || !matches!(t.status, ActionStatus::Active | ActionStatus::Pending)
            || now >= t.due
        {
            return Err(ActionBridgeError::Stale);
        }
        t.status = ActionStatus::Completed;
        self.events.push_back(BehaviorEvent::Completed(token));
        Ok(())
    }
    pub fn fail(
        &mut self,
        token: ActionToken,
        reason: ActionFailure,
    ) -> Result<(), ActionBridgeError> {
        let t = self
            .tickets
            .get_mut(&token.agent)
            .ok_or(ActionBridgeError::Stale)?;
        if t.token != token || !matches!(t.status, ActionStatus::Pending | ActionStatus::Active) {
            return Err(ActionBridgeError::Stale);
        }
        t.status = ActionStatus::Failed;
        self.events.push_back(BehaviorEvent::Failed(token, reason));
        Ok(())
    }
    pub fn cancel(&mut self, agent: AgentId) {
        if let Some(t) = self.tickets.get_mut(&agent) {
            if matches!(t.status, ActionStatus::Pending | ActionStatus::Active) {
                t.status = ActionStatus::Cancelled;
                self.events.push_back(BehaviorEvent::Cancelled(t.token));
            }
        }
    }
    pub fn expire(&mut self, now: SimulationTick) -> Vec<ActionToken> {
        let expired: Vec<_> = self
            .tickets
            .values()
            .filter(|t| {
                t.due <= now && matches!(t.status, ActionStatus::Pending | ActionStatus::Active)
            })
            .map(|t| t.token)
            .collect();
        for token in &expired {
            let _ = self.fail(*token, ActionFailure::Timeout);
        }
        expired
    }
    /// Transfer the same invocation, invalidating all callbacks from the old adapter.
    /// No new deadline, goal, task or claim is allocated.
    pub fn handoff(
        &mut self,
        agent: AgentId,
        execution: ActionExecution,
        now: SimulationTick,
        force: bool,
    ) -> Result<ActionToken, ActionBridgeError> {
        let old = self
            .active(agent)
            .cloned()
            .ok_or(ActionBridgeError::Stale)?;
        if now >= old.due {
            return Err(ActionBridgeError::Stale);
        }
        if old.execution == execution && !force {
            return Ok(old.token);
        }
        let generation = self
            .next_generation
            .checked_add(1)
            .ok_or(ActionBridgeError::Overflow)?;
        self.next_generation = generation;
        let token = ActionToken { agent, generation };
        let ticket = ActionTicket {
            token,
            work_id: old.invocation_id(),
            execution,
            status: ActionStatus::Pending,
            progress_tick: None,
            ..old.clone()
        };
        self.tickets.insert(agent, ticket.clone());
        self.events.push_back(BehaviorEvent::Cancelled(old.token));
        self.events.push_back(BehaviorEvent::Requested(ticket));
        Ok(token)
    }
    pub fn materialized(&mut self, agent: AgentId) {
        self.events.push_back(BehaviorEvent::Materialized(agent));
    }
    pub fn dematerialized(&mut self, agent: AgentId) {
        self.events.push_back(BehaviorEvent::Dematerialized(agent));
    }
    pub fn drain_events(&mut self) -> Vec<BehaviorEvent> {
        self.events.drain(..).collect()
    }
    pub fn checkpoint(&self) -> BehaviorCheckpoint {
        BehaviorCheckpoint {
            next_generation: self.next_generation,
            tickets: self
                .tickets
                .values()
                .filter(|t| matches!(t.status, ActionStatus::Pending | ActionStatus::Active))
                .cloned()
                .collect(),
        }
    }
    pub fn restore(saved: BehaviorCheckpoint, now: SimulationTick) -> Option<Self> {
        let mut tickets = BTreeMap::new();
        let mut generations = std::collections::BTreeSet::new();
        let mut invocations = std::collections::BTreeSet::new();
        for mut t in saved.tickets {
            if t.work_id == 0 {
                t.work_id = t.token.generation;
            }
            if t.progress_tick.is_some_and(|p| p > now)
                || t.work_id > t.token.generation
                || !generations.insert(t.token.generation)
                || !invocations.insert(t.work_id)
            {
                return None;
            }
            if t.token.generation == 0
                || t.token.generation > saved.next_generation
                || t.due <= now
                || !matches!(t.status, ActionStatus::Pending | ActionStatus::Active)
                || tickets.insert(t.token.agent, t).is_some()
            {
                return None;
            }
        }
        Some(Self {
            next_generation: saved.next_generation,
            tickets,
            events: VecDeque::new(),
        })
    }
}

impl ActionTicket {
    pub fn is_running(&self) -> bool {
        matches!(self.status, ActionStatus::Pending | ActionStatus::Active)
    }
    pub fn invocation_id(&self) -> u64 {
        if self.work_id == 0 {
            self.token.generation
        } else {
            self.work_id
        }
    }
}
