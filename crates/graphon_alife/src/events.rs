//! Bounded, persistent simulation events independent of streamed scenes.
use crate::{AgentId, AssetUid, EventId, FactionId, PortalId, RegionId, SimulationTick, SquadId};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum WorldEventKind {
    Weather {
        region: RegionId,
        intensity: f32,
    },
    Hazard {
        region: RegionId,
        intensity: f32,
        duration: u64,
    },
    PortalState {
        portal: PortalId,
        open: bool,
    },
    Attack {
        attacker: AgentId,
        defender: AgentId,
    },
    Death {
        agent: AgentId,
    },
    Trade {
        seller: AgentId,
        buyer: AgentId,
        item: AssetUid,
        quantity: u32,
    },
    Rumor {
        observer: AgentId,
        target: AgentId,
        confidence: f32,
    },
    Quest {
        key: AssetUid,
        active: bool,
    },
    Territory {
        region: RegionId,
        owner: Option<FactionId>,
    },
    Supply {
        region: RegionId,
        item: AssetUid,
        shortage: u64,
    },
    Population {
        region: RegionId,
        archetype: AssetUid,
        count: i32,
    },
    SquadOrder {
        squad: SquadId,
        destination: RegionId,
    },
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventScope {
    pub region: Option<RegionId>,
    pub faction: Option<FactionId>,
    pub agent: Option<AgentId>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorldEvent {
    pub id: EventId,
    /// Deduplication key: stable per event occurrence, not per event type.
    pub key: u64,
    pub scheduled: SimulationTick,
    pub expires: SimulationTick,
    pub scope: EventScope,
    pub kind: WorldEventKind,
    #[serde(default)]
    pub repeat_ticks: u64,
    #[serde(default)]
    pub critical: bool,
}
impl WorldEvent {
    fn valid(&self) -> bool {
        self.key != 0
            && self.expires > self.scheduled
            && match &self.kind {
                WorldEventKind::Weather { intensity, .. } => {
                    intensity.is_finite() && (0.0..=1.0).contains(intensity)
                }
                WorldEventKind::Hazard {
                    intensity,
                    duration,
                    ..
                } => *duration > 0 && intensity.is_finite() && (0.0..=1.0).contains(intensity),
                WorldEventKind::Rumor { confidence, .. } => {
                    confidence.is_finite() && (0.0..=1.0).contains(confidence)
                }
                WorldEventKind::Trade { quantity, .. } => *quantity > 0,
                _ => true,
            }
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventSubscription {
    pub id: u64,
    pub scope: EventScope,
    /// Name filter; None listens to every kind in the subscribed scope.
    #[serde(default)]
    pub class: Option<EventClass>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EventClass {
    Weather,
    Hazard,
    Navigation,
    Combat,
    Death,
    Trade,
    Rumor,
    Quest,
    Territory,
    Supply,
    Population,
    Squad,
}
impl WorldEventKind {
    pub fn class(&self) -> EventClass {
        match self {
            Self::Weather { .. } => EventClass::Weather,
            Self::Hazard { .. } => EventClass::Hazard,
            Self::PortalState { .. } => EventClass::Navigation,
            Self::Attack { .. } => EventClass::Combat,
            Self::Death { .. } => EventClass::Death,
            Self::Trade { .. } => EventClass::Trade,
            Self::Rumor { .. } => EventClass::Rumor,
            Self::Quest { .. } => EventClass::Quest,
            Self::Territory { .. } => EventClass::Territory,
            Self::Supply { .. } => EventClass::Supply,
            Self::Population { .. } => EventClass::Population,
            Self::SquadOrder { .. } => EventClass::Squad,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventsError {
    Invalid,
    Duplicate,
    Full,
    Exhausted,
    Stale,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EventsCheckpoint {
    pub next_id: u64,
    pub max_pending: usize,
    pub max_history: usize,
    pub pending: Vec<WorldEvent>,
    pub history: Vec<WorldEvent>,
    #[serde(default)]
    pub subscriptions: Vec<EventSubscription>,
}
#[derive(Default)]
pub struct WorldEvents {
    next_id: u64,
    max_pending: usize,
    max_history: usize,
    pending: BTreeMap<(SimulationTick, EventId), WorldEvent>,
    dedup: BTreeSet<(u64, SimulationTick)>,
    history: VecDeque<WorldEvent>,
    subscriptions: BTreeMap<u64, EventSubscription>,
}
impl WorldEvents {
    pub fn new(max_pending: usize, max_history: usize) -> Self {
        Self {
            next_id: 1,
            max_pending,
            max_history,
            ..Self::default()
        }
    }
    pub fn subscribe(&mut self, subscriber: EventSubscription) -> Result<(), EventsError> {
        if subscriber.id == 0 {
            return Err(EventsError::Invalid);
        }
        if self.subscriptions.contains_key(&subscriber.id) {
            return Err(EventsError::Duplicate);
        }
        self.subscriptions.insert(subscriber.id, subscriber);
        Ok(())
    }
    pub fn unsubscribe(&mut self, id: u64) {
        self.subscriptions.remove(&id);
    }
    pub fn subscriptions(&self) -> impl Iterator<Item = &EventSubscription> {
        self.subscriptions.values()
    }
    pub fn emit(
        &mut self,
        key: u64,
        now: SimulationTick,
        ttl: u64,
        scope: EventScope,
        kind: WorldEventKind,
        repeat_ticks: u64,
        critical: bool,
    ) -> Result<EventId, EventsError> {
        let expires = now
            .get()
            .checked_add(ttl)
            .filter(|n| *n > now.get())
            .ok_or(EventsError::Exhausted)?;
        let id = EventId::new(self.next_id).map_err(|_| EventsError::Exhausted)?;
        self.publish(WorldEvent {
            id,
            key,
            scheduled: now,
            expires: SimulationTick::new(expires),
            scope,
            kind,
            repeat_ticks,
            critical,
        })?;
        Ok(id)
    }
    pub fn publish(&mut self, event: WorldEvent) -> Result<(), EventsError> {
        if !event.valid() {
            return Err(EventsError::Invalid);
        }
        if self.pending.len() >= self.max_pending {
            return Err(EventsError::Full);
        }
        if self.dedup.contains(&(event.key, event.scheduled))
            || self.pending.keys().any(|(_, id)| *id == event.id)
            || self.history.iter().any(|h| h.id == event.id)
        {
            return Err(EventsError::Duplicate);
        }
        self.dedup.insert((event.key, event.scheduled));
        self.next_id = self.next_id.max(
            event
                .id
                .get()
                .checked_add(1)
                .ok_or(EventsError::Exhausted)?,
        );
        self.pending.insert((event.scheduled, event.id), event);
        Ok(())
    }
    pub fn scheduled_count(&self) -> usize {
        self.pending.len()
    }
    pub fn history(&self) -> impl Iterator<Item = &WorldEvent> {
        self.history.iter()
    }
    pub fn due(&mut self, now: SimulationTick, budget: usize) -> Vec<WorldEvent> {
        let keys: Vec<_> = self
            .pending
            .range(..=(now, EventId::new(u64::MAX).expect("nonzero")))
            .take(budget)
            .map(|(key, _)| *key)
            .collect();
        let mut outgoing = Vec::new();
        for key in keys {
            let Some(mut event) = self.pending.remove(&key) else {
                continue;
            };
            self.dedup.remove(&(event.key, event.scheduled));
            if now >= event.expires {
                continue;
            }
            // A recurring event receives a fresh identity, while the history
            // keeps the original occurrence and deduplication key.
            if event.repeat_ticks > 0 {
                let elapsed = now.get().saturating_sub(event.scheduled.get());
                let jumps = elapsed / event.repeat_ticks + 1;
                if let Some(offset) = jumps.checked_mul(event.repeat_ticks) {
                    if let (Some(tick), Some(expires)) = (
                        event.scheduled.get().checked_add(offset),
                        event.expires.get().checked_add(offset),
                    ) {
                        if tick > now.get() && self.pending.len() < self.max_pending {
                            if let Ok(id) = EventId::new(self.next_id) {
                                let future = WorldEvent {
                                    id,
                                    scheduled: SimulationTick::new(tick),
                                    expires: SimulationTick::new(expires),
                                    ..event.clone()
                                };
                                let _ = self.publish(future);
                            }
                        }
                    }
                }
            }
            event.repeat_ticks = 0;
            outgoing.push(event.clone());
            if self.max_history > 0 {
                self.history.push_back(event);
                while self.history.len() > self.max_history {
                    self.history.pop_front();
                }
            }
        }
        outgoing
    }
    pub fn recipients(&self, event: &WorldEvent) -> Vec<u64> {
        self.subscriptions
            .values()
            .filter(|s| {
                s.class.is_none_or(|class| class == event.kind.class())
                    && s.scope.region.is_none_or(|r| event.scope.region == Some(r))
                    && s.scope
                        .faction
                        .is_none_or(|f| event.scope.faction == Some(f))
                    && s.scope.agent.is_none_or(|a| event.scope.agent == Some(a))
            })
            .map(|s| s.id)
            .collect()
    }
    pub fn checkpoint(&self) -> EventsCheckpoint {
        EventsCheckpoint {
            next_id: self.next_id,
            max_pending: self.max_pending,
            max_history: self.max_history,
            pending: self.pending.values().cloned().collect(),
            history: self.history.iter().cloned().collect(),
            subscriptions: self.subscriptions.values().cloned().collect(),
        }
    }
    pub fn restore(saved: EventsCheckpoint, now: SimulationTick) -> Result<Self, EventsError> {
        let mut bus = Self::new(saved.max_pending, saved.max_history);
        for event in saved.pending {
            if event.scheduled > event.expires || now >= event.expires {
                return Err(EventsError::Stale);
            }
            bus.publish(event)?;
        }
        if saved.history.len() > saved.max_history {
            return Err(EventsError::Invalid);
        }
        for event in saved.history {
            if !event.valid() || event.scheduled > now {
                return Err(EventsError::Invalid);
            }
            bus.history.push_back(event);
        }
        for subscriber in saved.subscriptions {
            bus.subscribe(subscriber)?;
        }
        if saved.next_id < bus.next_id {
            return Err(EventsError::Stale);
        }
        bus.next_id = saved.next_id;
        Ok(bus)
    }
}
