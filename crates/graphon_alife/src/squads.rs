//! Persistent squads. No scene entity handles or transient group IDs.
use crate::{
    AgentId, AgentRegistry, AssetUid, FactionId, RegionId, RegistryError, SimulationTick, SquadId,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SquadRole {
    Leader,
    Scout,
    Fighter,
    Medic,
    Trader,
    Support,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Formation {
    Free,
    Column,
    Line,
    Wedge,
    Circle,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SquadOrder {
    pub destination: RegionId,
    pub rally: [f32; 3],
    pub goal: Option<AssetUid>,
    pub issued: SimulationTick,
    pub priority: i32,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SquadRecord {
    pub id: SquadId,
    pub leader: AgentId,
    pub faction: Option<FactionId>,
    pub roles: BTreeMap<AgentId, SquadRole>,
    pub formation: Formation,
    pub order: Option<SquadOrder>,
    #[serde(default)]
    pub overrides: BTreeMap<AgentId, SquadOrder>,
    #[serde(default)]
    pub morale: f32,
    pub revision: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SquadError {
    Duplicate,
    Missing,
    MemberAssigned,
    Invalid,
    Stale,
    Exhausted,
    Registry(RegistryError),
}
impl From<RegistryError> for SquadError {
    fn from(value: RegistryError) -> Self {
        Self::Registry(value)
    }
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SquadsCheckpoint {
    pub squads: Vec<SquadRecord>,
}
#[derive(Default)]
pub struct SquadSystem {
    squads: BTreeMap<SquadId, SquadRecord>,
    membership: BTreeMap<AgentId, SquadId>,
}
impl SquadSystem {
    pub fn squad(&self, id: SquadId) -> Option<&SquadRecord> {
        self.squads.get(&id)
    }
    pub fn of(&self, id: AgentId) -> Option<SquadId> {
        self.membership.get(&id).copied()
    }
    pub fn records(&self) -> impl Iterator<Item = &SquadRecord> {
        self.squads.values()
    }
    pub fn create(
        &mut self,
        mut squad: SquadRecord,
        registry: &mut AgentRegistry,
    ) -> Result<(), SquadError> {
        if self.squads.contains_key(&squad.id) {
            return Err(SquadError::Duplicate);
        }
        if squad.roles.is_empty()
            || !squad.roles.contains_key(&squad.leader)
            || squad.roles.keys().any(|a| self.membership.contains_key(a))
            || !squad.morale.is_finite()
            || !(0.0..=1.0).contains(&squad.morale)
            || !Self::valid_order(squad.order.as_ref())
        {
            return Err(SquadError::Invalid);
        }
        let records = self.members_preflight(&squad.roles, registry, squad.faction)?;
        for role in squad.roles.values_mut() {
            if *role == SquadRole::Leader {
                *role = SquadRole::Fighter;
            }
        }
        squad.roles.insert(squad.leader, SquadRole::Leader);
        squad.revision = 0;
        for (agent, revision, faction) in records {
            registry.set_membership(agent, revision, faction, Some(squad.id))?;
            self.membership.insert(agent, squad.id);
        }
        self.squads.insert(squad.id, squad);
        Ok(())
    }
    fn valid_order(order: Option<&SquadOrder>) -> bool {
        order.is_none_or(|o| o.rally.iter().all(|n| n.is_finite()))
    }
    fn members_preflight(
        &self,
        roles: &BTreeMap<AgentId, SquadRole>,
        registry: &AgentRegistry,
        faction: Option<FactionId>,
    ) -> Result<Vec<(AgentId, u64, Option<FactionId>)>, SquadError> {
        let mut records = Vec::new();
        for &id in roles.keys() {
            if self.membership.contains_key(&id) {
                return Err(SquadError::MemberAssigned);
            }
            let r = registry.get(id).ok_or(SquadError::Missing)?;
            if !r.is_alive()
                || r.revision == u64::MAX
                || r.squad.is_some()
                || faction.is_some() && r.faction.is_some() && r.faction != faction
            {
                return Err(SquadError::Invalid);
            }
            records.push((id, r.revision, r.faction.or(faction)));
        }
        Ok(records)
    }
    pub fn issue(&mut self, id: SquadId, order: SquadOrder) -> Result<(), SquadError> {
        if !Self::valid_order(Some(&order)) {
            return Err(SquadError::Invalid);
        }
        let squad = self.squads.get_mut(&id).ok_or(SquadError::Missing)?;
        squad.revision = squad.revision.checked_add(1).ok_or(SquadError::Exhausted)?;
        squad.order = Some(order);
        Ok(())
    }
    pub fn override_order(
        &mut self,
        id: SquadId,
        agent: AgentId,
        order: Option<SquadOrder>,
    ) -> Result<(), SquadError> {
        if !Self::valid_order(order.as_ref()) {
            return Err(SquadError::Invalid);
        }
        let squad = self.squads.get_mut(&id).ok_or(SquadError::Missing)?;
        if !squad.roles.contains_key(&agent) {
            return Err(SquadError::Missing);
        }
        squad.revision = squad.revision.checked_add(1).ok_or(SquadError::Exhausted)?;
        if let Some(order) = order {
            squad.overrides.insert(agent, order);
        } else {
            squad.overrides.remove(&agent);
        }
        Ok(())
    }
    pub fn order_for(&self, agent: AgentId) -> Option<&SquadOrder> {
        let squad = self.squad(self.of(agent)?)?;
        squad.overrides.get(&agent).or(squad.order.as_ref())
    }
    pub fn add_member(
        &mut self,
        id: SquadId,
        agent: AgentId,
        role: SquadRole,
        registry: &mut AgentRegistry,
    ) -> Result<(), SquadError> {
        let s = self.squad(id).ok_or(SquadError::Missing)?;
        if s.roles.contains_key(&agent) {
            return Err(SquadError::Duplicate);
        }
        let members = BTreeMap::from([(agent, role)]);
        let records = self.members_preflight(&members, registry, s.faction)?;
        let revision = s.revision.checked_add(1).ok_or(SquadError::Exhausted)?;
        let (member, old, faction) = records[0];
        registry.set_membership(member, old, faction, Some(id))?;
        let s = self.squads.get_mut(&id).expect("preflight");
        s.roles.insert(agent, role);
        s.revision = revision;
        self.membership.insert(agent, id);
        Ok(())
    }
    pub fn remove_member(
        &mut self,
        agent: AgentId,
        registry: &mut AgentRegistry,
    ) -> Result<(), SquadError> {
        let squad_id = self.of(agent).ok_or(SquadError::Missing)?;
        let old = self.squad(squad_id).ok_or(SquadError::Missing)?;
        let next = old.revision.checked_add(1).ok_or(SquadError::Exhausted)?;
        if let Some(r) = registry.get(agent).cloned().filter(|r| r.is_alive()) {
            registry.set_membership(agent, r.revision, r.faction, None)?;
        }
        let squad = self.squads.get_mut(&squad_id).unwrap();
        squad.roles.remove(&agent);
        squad.overrides.remove(&agent);
        squad.revision = next;
        self.membership.remove(&agent);
        if squad.roles.is_empty() {
            self.squads.remove(&squad_id);
        } else if squad.leader == agent {
            Self::elect(squad);
        }
        Ok(())
    }
    fn elect(squad: &mut SquadRecord) {
        if let Some((&leader, _)) = squad.roles.iter().min_by_key(|(id, role)| {
            (
                match role {
                    SquadRole::Fighter => 0,
                    SquadRole::Scout => 1,
                    SquadRole::Medic => 2,
                    SquadRole::Trader => 3,
                    SquadRole::Support => 4,
                    SquadRole::Leader => 5,
                },
                **id,
            )
        }) {
            squad.leader = leader;
            for role in squad.roles.values_mut() {
                if *role == SquadRole::Leader {
                    *role = SquadRole::Fighter;
                }
            }
            squad.roles.insert(leader, SquadRole::Leader);
        }
    }
    /// Reconcile death, removal and external membership changes at a committed tick.
    pub fn reconcile(&mut self, registry: &AgentRegistry) -> Vec<(SquadId, AgentId)> {
        let missing: Vec<_> = self
            .membership
            .iter()
            .filter(|(agent, squad)| {
                !registry
                    .get(**agent)
                    .is_some_and(|r| r.is_alive() && r.squad == Some(**squad))
            })
            .map(|(agent, _)| *agent)
            .collect();
        let mut new_leaders = Vec::new();
        for id in missing {
            let Some(squad_id) = self.membership.remove(&id) else {
                continue;
            };
            let Some(squad) = self.squads.get_mut(&squad_id) else {
                continue;
            };
            squad.roles.remove(&id);
            squad.overrides.remove(&id);
            squad.revision = squad.revision.saturating_add(1);
            if squad.roles.is_empty() {
                self.squads.remove(&squad_id);
            } else if squad.leader == id {
                Self::elect(squad);
                new_leaders.push((squad_id, squad.leader));
            }
        }
        new_leaders
    }
    pub fn merge(
        &mut self,
        destination: SquadId,
        source: SquadId,
        registry: &mut AgentRegistry,
    ) -> Result<(), SquadError> {
        if destination == source {
            return Err(SquadError::Invalid);
        }
        let dst = self
            .squad(destination)
            .cloned()
            .ok_or(SquadError::Missing)?;
        let src = self.squad(source).cloned().ok_or(SquadError::Missing)?;
        if dst.faction != src.faction {
            return Err(SquadError::Invalid);
        }
        dst.revision.checked_add(1).ok_or(SquadError::Exhausted)?;
        for agent in src.roles.keys() {
            let r = registry.get(*agent).ok_or(SquadError::Missing)?;
            if !r.is_alive() || r.squad != Some(source) || r.revision == u64::MAX {
                return Err(SquadError::Stale);
            }
        }
        for (&agent, &role) in &src.roles {
            let r = registry.get(agent).unwrap().clone();
            registry.set_membership(agent, r.revision, r.faction, Some(destination))?;
            self.membership.insert(agent, destination);
            self.squads.get_mut(&destination).unwrap().roles.insert(
                agent,
                if role == SquadRole::Leader {
                    SquadRole::Fighter
                } else {
                    role
                },
            );
        }
        self.squads.get_mut(&destination).unwrap().revision += 1;
        self.squads.remove(&source);
        Ok(())
    }
    pub fn split(
        &mut self,
        source: SquadId,
        new_id: SquadId,
        members: BTreeSet<AgentId>,
        registry: &mut AgentRegistry,
    ) -> Result<(), SquadError> {
        if members.is_empty() || self.squads.contains_key(&new_id) {
            return Err(SquadError::Invalid);
        }
        let old = self.squad(source).cloned().ok_or(SquadError::Missing)?;
        if members.len() >= old.roles.len() || !members.iter().all(|id| old.roles.contains_key(id))
        {
            return Err(SquadError::Invalid);
        }
        let mut moved = old.clone();
        moved.id = new_id;
        moved.roles.retain(|id, _| members.contains(id));
        moved.overrides.retain(|id, _| members.contains(id));
        Self::elect(&mut moved);
        moved.revision = 0;
        for &agent in &members {
            let record = registry.get(agent).ok_or(SquadError::Missing)?;
            if !record.is_alive() || record.squad != Some(source) || record.revision == u64::MAX {
                return Err(SquadError::Stale);
            }
        }
        old.revision.checked_add(1).ok_or(SquadError::Exhausted)?;
        for &agent in &members {
            let record = registry.get(agent).cloned().unwrap();
            registry.set_membership(agent, record.revision, record.faction, Some(new_id))?;
            self.membership.insert(agent, new_id);
        }
        let left = self.squads.get_mut(&source).unwrap();
        for agent in &members {
            left.roles.remove(agent);
            left.overrides.remove(agent);
        }
        left.revision += 1;
        if !left.roles.contains_key(&left.leader) {
            Self::elect(left);
        }
        self.squads.insert(new_id, moved);
        Ok(())
    }
    pub fn checkpoint(&self) -> SquadsCheckpoint {
        SquadsCheckpoint {
            squads: self.squads.values().cloned().collect(),
        }
    }
    pub fn restore(saved: SquadsCheckpoint, registry: &AgentRegistry) -> Result<Self, SquadError> {
        let mut result = Self::default();
        for squad in saved.squads {
            if result.squads.contains_key(&squad.id)
                || squad.roles.is_empty()
                || squad.roles.get(&squad.leader) != Some(&SquadRole::Leader)
                || !Self::valid_order(squad.order.as_ref())
                || !squad.morale.is_finite()
                || !(0.0..=1.0).contains(&squad.morale)
            {
                return Err(SquadError::Invalid);
            }
            for &agent in squad.roles.keys() {
                if result.membership.insert(agent, squad.id).is_some() {
                    return Err(SquadError::MemberAssigned);
                }
                let r = registry.get(agent).ok_or(SquadError::Missing)?;
                if !r.is_alive()
                    || r.squad != Some(squad.id)
                    || squad.faction.is_some() && r.faction != squad.faction
                {
                    return Err(SquadError::Invalid);
                }
            }
            result.squads.insert(squad.id, squad);
        }
        Ok(result)
    }
}
