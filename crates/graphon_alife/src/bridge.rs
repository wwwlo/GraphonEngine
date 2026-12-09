use crate::{AgentHandoffState,AgentId,AgentRecord,AgentRegistry,LifeState,RegionId,RegistryError,ResidencyRegistry,Pin};
use std::collections::{BTreeMap,BTreeSet};

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum BridgeError { Registry(RegistryError), NotResident, Visible, InvalidBinding, Duplicate, UnsafePosition, Backend, Stale }
impl From<RegistryError> for BridgeError{fn from(e:RegistryError)->Self{Self::Registry(e)}}
#[derive(Clone,Debug,PartialEq,Eq)]
pub struct EntityBinding {pub root:u64,pub entities:Vec<u64>}
#[derive(Clone,Debug)]
struct ActiveBinding {binding:EntityBinding,region:RegionId,generation:u64}
#[derive(Clone,Debug)]
pub struct LocalObservation {pub region:RegionId,pub position:[f32;3],pub state:AgentHandoffState}
/// Host operations must be atomic on failure; spawn must reserve fresh entity
/// IDs and clean up partial construction before returning an error.
pub trait AgentBackend {
    fn safe_position(&self,agent:&AgentRecord)->Option<[f32;3]>;
    fn visible(&self,region:RegionId,position:[f32;3])->bool;
    fn spawn(&mut self,agent:&AgentRecord,position:[f32;3])->Result<EntityBinding,BridgeError>;
    fn observe(&mut self,agent:&AgentRecord,binding:&EntityBinding)->Result<LocalObservation,BridgeError>;
    fn despawn(&mut self,binding:&EntityBinding)->Result<(),BridgeError>;
    /// Transfer the representation to corpse/loot ownership, never spawn again.
    fn retire(&mut self,binding:&EntityBinding)->Result<(),BridgeError>;
    /// A backend may retain the dead presentation as a region-owned corpse.
    /// Return the retained IDs (a subset of binding.entities), not a new live agent.
    fn retire_into_region(&mut self,binding:&EntityBinding)->Result<Vec<u64>,BridgeError>{self.retire(binding)?;Ok(Vec::new())}
}
#[derive(Default)]
pub struct OnlineBridge {active:BTreeMap<AgentId,ActiveBinding>,reverse:BTreeMap<u64,AgentId>,corpses:BTreeMap<AgentId,(RegionId,Vec<u64>)>}
impl OnlineBridge {
    pub fn corpses(&self)->impl Iterator<Item=(AgentId,RegionId,&[u64])>+'_ {self.corpses.iter().map(|(id,(r,ids))|(*id,*r,ids.as_slice()))}
    pub fn restore_corpse(&mut self,id:AgentId,region:RegionId,ids:Vec<u64>){self.corpses.insert(id,(region,ids));}
    pub fn forget_region_corpses(&mut self,region:RegionId){self.corpses.retain(|_,(r,_)|*r!=region);}
    pub fn forget_corpse_entity(&mut self,entity:u64){self.corpses.retain(|_,(_,ids)|{ids.retain(|id|*id!=entity);!ids.is_empty()});}
    pub fn len(&self)->usize{self.active.len()}
    pub fn agents(&self)->impl Iterator<Item=AgentId>+'_ {self.active.keys().copied()}
    pub fn region(&self,id:AgentId)->Option<RegionId>{self.active.get(&id).map(|a|a.region)}
    pub fn sync_observation<B:AgentBackend>(&self,registry:&mut AgentRegistry,backend:&mut B,id:AgentId)->Result<(),BridgeError>{
        let active=self.active.get(&id).ok_or(BridgeError::Stale)?;
        let record=registry.get(id).ok_or(RegistryError::MissingAgent)?.clone();
        if record.life!=LifeState::Active||record.generation!=active.generation{return Err(BridgeError::Stale)}
        let observation=backend.observe(&record,&active.binding)?;
        if observation.region!=active.region||observation.position.iter().any(|v|!v.is_finite()){return Err(BridgeError::UnsafePosition)}
        if record.position!=observation.position||AgentHandoffState::from_record(&record)!=observation.state{
            registry.apply_online_state(id,record.revision,observation.region,observation.position,observation.state)?;
        }
        Ok(())
    }
    /// Reconcile an existing prefab after a save restore. No new entity is spawned.
    pub fn adopt_existing(&mut self,registry:&AgentRegistry,residency:&mut ResidencyRegistry,id:AgentId,binding:EntityBinding)->Result<(),BridgeError>{
        let record=registry.get(id).ok_or(RegistryError::MissingAgent)?;
        if record.life!=LifeState::Active||!residency.loaded(record.region)||self.active.contains_key(&id){return Err(BridgeError::Stale)}
        let unique:BTreeSet<_>=binding.entities.iter().copied().collect();
        if binding.root==0||!unique.contains(&binding.root)||unique.len()!=binding.entities.len()||unique.iter().any(|e|*e==0||self.reverse.contains_key(e)||residency.owner(*e).is_some()){return Err(BridgeError::InvalidBinding)}
        residency.pin(record.region,Pin::Agent(id)).map_err(|_|BridgeError::NotResident)?;
        for e in &binding.entities{self.reverse.insert(*e,id);}
        self.active.insert(id,ActiveBinding{binding,region:record.region,generation:record.generation});Ok(())
    }
    pub fn is_empty(&self)->bool{self.active.is_empty()}
    pub fn agent_for(&self,entity:u64)->Option<AgentId>{self.reverse.get(&entity).copied()}
    pub fn forget_child(&mut self,entity:u64){if let Some(id)=self.reverse.get(&entity).copied(){if let Some(a)=self.active.get_mut(&id){if a.binding.root!=entity{a.binding.entities.retain(|e|*e!=entity);self.reverse.remove(&entity);}}}}
    pub fn binding(&self,id:AgentId)->Option<&EntityBinding>{self.active.get(&id).map(|a|&a.binding)}
    fn remove_binding(&mut self,id:AgentId){if let Some(active)=self.active.remove(&id){for entity in active.binding.entities{self.reverse.remove(&entity);}}}
    pub fn materialize<B:AgentBackend>(&mut self,registry:&mut AgentRegistry,residency:&mut ResidencyRegistry,backend:&mut B,id:AgentId)->Result<(),BridgeError>{
        if self.active.contains_key(&id){return Err(BridgeError::Duplicate)}
        let record=registry.get(id).ok_or(RegistryError::MissingAgent)?.clone();
        if record.life!=LifeState::Unmaterialized{return Err(BridgeError::Stale)}
        if !residency.loaded(record.region){return Err(BridgeError::NotResident)}
        if record.revision>u64::MAX-3{return Err(RegistryError::Exhausted.into())}
        let position=backend.safe_position(&record).filter(|p|p.iter().all(|v|v.is_finite())).ok_or(BridgeError::UnsafePosition)?;
        if backend.visible(record.region,position){return Err(BridgeError::Visible)}
        residency.pin(record.region,Pin::Agent(id)).map_err(|_|BridgeError::NotResident)?;
        let token=match registry.begin_transition(id,record.revision,LifeState::Activating){Ok(t)=>t,Err(e)=>{residency.unpin(record.region,Pin::Agent(id));return Err(e.into())}};
        let binding=match backend.spawn(&record,position){Ok(b)=>b,Err(e)=>{registry.finish_transition(token,false)?;residency.unpin(record.region,Pin::Agent(id));return Err(e)}};
        let unique:BTreeSet<_>=binding.entities.iter().copied().collect();
        if binding.root==0||!unique.contains(&binding.root)||unique.len()!=binding.entities.len()||unique.iter().any(|e|*e==0||self.reverse.contains_key(e)||residency.owner(*e).is_some()){
            // A malformed backend binding must not delete an existing agent.
            // Rollback is the backend's responsibility when IDs overlap.
            let cleanup=if unique.iter().all(|e|!self.reverse.contains_key(e)&&residency.owner(*e).is_none()){backend.despawn(&binding)}else{Ok(())};
            registry.finish_transition(token,false)?;residency.unpin(record.region,Pin::Agent(id));cleanup?;return Err(BridgeError::InvalidBinding)
        }
        let revision=registry.get(id).unwrap().revision;
        registry.set_location(id,revision,record.region,position)?;
        registry.finish_transition(token,true)?;
        for entity in &binding.entities{self.reverse.insert(*entity,id);}
        self.active.insert(id,ActiveBinding{binding,region:record.region,generation:token.generation});Ok(())
    }
    pub fn dematerialize<B:AgentBackend>(&mut self,registry:&mut AgentRegistry,residency:&mut ResidencyRegistry,backend:&mut B,id:AgentId)->Result<(),BridgeError>{
        let active=self.active.get(&id).ok_or(BridgeError::Stale)?.clone();
        let record=registry.get(id).ok_or(RegistryError::MissingAgent)?.clone();
        if record.life!=LifeState::Active||record.generation!=active.generation{return Err(BridgeError::Stale)}
        if record.revision>u64::MAX-3{return Err(RegistryError::Exhausted.into())}
        let observation=backend.observe(&record,&active.binding)?;
        if observation.region!=active.region||observation.position.iter().any(|v|!v.is_finite()){return Err(BridgeError::UnsafePosition)}
        if backend.visible(observation.region,observation.position){return Err(BridgeError::Visible)}
        registry.validate_online_state(id,observation.region,observation.position,&observation.state)?;
        let token=registry.begin_transition(id,record.revision,LifeState::Deactivating)?;
        if let Err(e)=backend.despawn(&active.binding){
            registry.finish_transition(token,false)?;
            self.active.get_mut(&id).unwrap().generation=token.generation;
            return Err(e)
        }
        let revision=registry.get(id).unwrap().revision;
        registry.apply_online_state(id,revision,observation.region,observation.position,observation.state)?;
        registry.finish_transition(token,true)?;
        self.remove_binding(id);residency.unpin(active.region,Pin::Agent(id));Ok(())
    }
    pub fn reconcile_death<B:AgentBackend>(&mut self,registry:&AgentRegistry,residency:&mut ResidencyRegistry,backend:&mut B,id:AgentId)->Result<(),BridgeError>{
        let active=self.active.get(&id).ok_or(BridgeError::Stale)?.clone();
        let record=registry.get(id).ok_or(RegistryError::MissingAgent)?;
        match record.life{
            LifeState::Dead=>{
                if !residency.can_adopt(active.region,&active.binding.entities){return Err(BridgeError::InvalidBinding)}
                let retained=backend.retire_into_region(&active.binding)?;
                if retained.iter().any(|e|!active.binding.entities.contains(e)){return Err(BridgeError::InvalidBinding)}
                residency.adopt_entities(active.region,&retained).map_err(|_|BridgeError::InvalidBinding)?;
                if !retained.is_empty(){self.corpses.insert(id,(active.region,retained));}
            },
            LifeState::Removed=>backend.despawn(&active.binding)?,_=>return Err(BridgeError::Stale)
        }
        self.remove_binding(id);residency.unpin(active.region,Pin::Agent(id));Ok(())
    }
}
