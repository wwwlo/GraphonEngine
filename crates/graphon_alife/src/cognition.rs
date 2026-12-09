//! Opt-in autonomous policy coordination. All mutations run on the simulation
//! owner thread; GOAP and scoring never access live entity handles.
use crate::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GoalProgram {
    pub goal: GoalDefinition,
    pub desired: Vec<Condition>,
    pub actions: Vec<ActionSpec>,
    #[serde(default)] pub relief: BTreeMap<AssetUid, BTreeMap<NeedKind,f32>>,
}
impl GoalProgram {
    pub fn valid(&self)->bool {
        self.goal.valid() && !self.actions.is_empty()
            && self.actions.iter().all(ActionSpec::valid)
            && self.actions.iter().map(|a|a.id).collect::<BTreeSet<_>>().len()==self.actions.len()
            && self.desired.iter().map(|f|f.key).collect::<BTreeSet<_>>().len()==self.desired.len()
            && self.relief.iter().all(|(id,relief)|self.actions.iter().any(|a|a.id==*id)
                && relief.values().all(|v|v.is_finite() && (0.0..=1.0).contains(v)))
    }
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CognitionCheckpoint {
    pub terrain: Option<TerrainCheckpoint>,
    pub needs: NeedsCheckpoint,
    pub utility: UtilityCheckpoint,
    pub knowledge: KnowledgeCheckpoint,
    pub behavior: BehaviorCheckpoint,
    pub programs: BTreeMap<AssetUid,Vec<GoalProgram>>,
    pub facts: BTreeMap<AgentId,WorldFacts>,
    #[serde(default)] pub contexts:BTreeMap<AgentId,UtilityContext>,
    pub fact_revision: BTreeMap<AgentId,u64>,
    pub next_decision: BTreeMap<AgentId,SimulationTick>,
    pub offline_finish: BTreeMap<AgentId,SimulationTick>,
    pub retry_after: BTreeMap<AgentId,SimulationTick>,
    pub failure_count: BTreeMap<AgentId,u32>,
    #[serde(default)] pub blocked_actions:BTreeMap<AgentId,BTreeMap<AssetUid,SimulationTick>>,
    pub requested: BTreeMap<AgentId,AssetUid>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CognitionError {
    InvalidPolicy, MissingAgent, UnknownGoal, NoAction, Stale,
    Terrain(TerrainError), Needs(NeedsError), Behavior(ActionBridgeError),
}
impl From<TerrainError> for CognitionError {fn from(e:TerrainError)->Self{Self::Terrain(e)}}
impl From<NeedsError> for CognitionError {fn from(e:NeedsError)->Self{Self::Needs(e)}}
impl From<ActionBridgeError> for CognitionError {fn from(e:ActionBridgeError)->Self{Self::Behavior(e)}}

pub struct CognitionRuntime {
    pub terrains: TerrainSystem,
    pub needs: NeedsSystem,
    pub selector: UtilitySelector,
    pub planner: GoapPlanner,
    pub knowledge: KnowledgeSystem,
    pub behavior: BehaviorBridge,
    programs:BTreeMap<AssetUid,Vec<GoalProgram>>,
    facts:BTreeMap<AgentId,WorldFacts>,
    fact_revision:BTreeMap<AgentId,u64>,
    next_decision:BTreeMap<AgentId,SimulationTick>,
    offline_finish:BTreeMap<AgentId,SimulationTick>,
    retry_after:BTreeMap<AgentId,SimulationTick>,
    failure_count:BTreeMap<AgentId,u32>,
    blocked_actions:BTreeMap<AgentId,BTreeMap<AssetUid,SimulationTick>>,
    requested:BTreeMap<AgentId,AssetUid>,
    contexts:BTreeMap<AgentId,UtilityContext>,
}
impl CognitionRuntime {
    pub fn new(day_ticks:u64)->Self{
        Self{terrains:TerrainSystem::new(day_ticks.max(1)).expect("nonzero day"),
            needs:NeedsSystem::default(),selector:UtilitySelector::default(),
            planner:GoapPlanner::new(128),knowledge:KnowledgeSystem::default(),
            behavior:BehaviorBridge::default(),programs:BTreeMap::new(),facts:BTreeMap::new(),
            fact_revision:BTreeMap::new(),next_decision:BTreeMap::new(),offline_finish:BTreeMap::new(),
            retry_after:BTreeMap::new(),failure_count:BTreeMap::new(),blocked_actions:BTreeMap::new(),
            requested:BTreeMap::new(),contexts:BTreeMap::new()}
    }
    pub fn configure(&mut self, archetype:AssetUid, goals:Vec<GoalProgram>)->Result<(),CognitionError>{
        if goals.iter().any(|g|!g.valid())
            || goals.iter().map(|g|g.goal.id).collect::<BTreeSet<_>>().len()!=goals.len() {
            return Err(CognitionError::InvalidPolicy);
        }
        self.programs.insert(archetype,goals);
        self.planner.clear();
        Ok(())
    }
    pub fn programs(&self,archetype:AssetUid)->Option<&[GoalProgram]>{self.programs.get(&archetype).map(Vec::as_slice)}
    pub fn set_facts(&mut self,agent:AgentId,facts:WorldFacts){
        self.facts.insert(agent,facts);
        *self.fact_revision.entry(agent).or_default()+=1;
        self.planner.clear();
        self.wake(agent,SimulationTick::ZERO);
    }
    pub fn facts(&self,agent:AgentId)->Option<&WorldFacts>{self.facts.get(&agent)}
    pub fn set_context(&mut self,agent:AgentId,context:UtilityContext,now:SimulationTick)->Result<(),CognitionError>{
        if !context.valid(){return Err(CognitionError::InvalidPolicy)}
        self.contexts.insert(agent,context);
        self.wake(agent,now);
        Ok(())
    }
    pub fn set_threat(&mut self,agent:AgentId,threat:f32,now:SimulationTick){
        if threat.is_finite() && (0.0..=1.0).contains(&threat) {
            let context=self.contexts.entry(agent).or_default();
            if context.threat!=threat {context.threat=threat;self.wake(agent,now);}
        }
    }
    pub fn request_goal(&mut self,agent:AgentId,goal:AssetUid,now:SimulationTick) {
        self.requested.insert(agent,goal); self.wake(agent,now);
    }
    pub fn clear_requested_goal(&mut self,agent:AgentId,now:SimulationTick){
        if self.requested.remove(&agent).is_some(){self.wake(agent,now);}
    }
    pub fn wake(&mut self,agent:AgentId,now:SimulationTick) {
        self.next_decision.entry(agent).and_modify(|due|*due=(*due).min(now)).or_insert(now);
    }
    pub fn seed(&mut self,registry:&AgentRegistry,now:SimulationTick) {
        for agent in registry.records().filter(|r|r.life.is_alive()){
            if self.programs.contains_key(&agent.archetype) || self.needs.profiles().contains_key(&agent.archetype) {
                self.next_decision.entry(agent.id).or_insert(now);
                self.needs.initialize(agent,now);
            }
        }
    }
    pub fn active_action(&self,agent:AgentId)->Option<&ActionTicket>{self.behavior.ticket(agent)}
    pub fn action_spec(&self,agent:&AgentRecord,action:AssetUid)->Option<&ActionSpec>{
        self.programs.get(&agent.archetype)?.iter()
            .flat_map(|p|&p.actions).find(|a|a.id==action)
    }
    fn release_claim(&mut self,agent:AgentId) {
        if let Some(lease)=self.terrains.lease(agent){let _=self.terrains.release(lease);}
    }
    fn backoff(&mut self,agent:AgentId,now:SimulationTick) {
        let failures=self.failure_count.entry(agent).or_default();
        *failures=failures.saturating_add(1);
        let delay=1u64 << (*failures).min(8);
        self.retry_after.insert(agent,SimulationTick::new(now.get().saturating_add(delay)));
        self.next_decision.insert(agent,SimulationTick::new(now.get().saturating_add(delay)));
    }
    pub fn complete(&mut self,token:ActionToken,now:SimulationTick)->Result<(),CognitionError>{
        let ticket=self.behavior.ticket(token.agent).cloned().ok_or(CognitionError::Stale)?;
        if ticket.token!=token {return Err(CognitionError::Stale)}
        let action=self.programs.values().flat_map(|programs|programs.iter())
            .filter(|p|Some(p.goal.id)==ticket.goal)
            .flat_map(|p|p.actions.iter()).find(|a|a.id==ticket.action)
            .cloned().ok_or(CognitionError::NoAction)?;
        self.behavior.complete(token,now)?;
        let facts=self.facts.entry(token.agent).or_default();
        *facts=action.result(facts);
        *self.fact_revision.entry(token.agent).or_default()+=1;
        for program in self.programs.values().flat_map(|p|p.iter()).filter(|p|Some(p.goal.id)==ticket.goal) {
            if let Some(relief)=program.relief.get(&ticket.action) {
                for (need,amount) in relief {let _=self.needs.apply_relief(token.agent,*need,*amount);}
                break;
            }
        }
        self.release_claim(token.agent);
        self.offline_finish.remove(&token.agent);
        self.failure_count.remove(&token.agent);
        self.retry_after.remove(&token.agent);
        self.blocked_actions.remove(&token.agent);
        self.wake(token.agent,now);
        Ok(())
    }
    pub fn fail(&mut self,token:ActionToken,reason:ActionFailure,now:SimulationTick)->Result<(),CognitionError>{
        let action=self.behavior.ticket(token.agent).filter(|ticket|ticket.token==token)
            .map(|ticket|ticket.action).ok_or(CognitionError::Stale)?;
        self.behavior.fail(token,reason)?;
        if !matches!(reason,ActionFailure::Interrupted) {
            self.blocked_actions.entry(token.agent).or_default().insert(action,
                SimulationTick::new(now.get().saturating_add(32)));
        }
        self.planner.clear();
        self.release_claim(token.agent);
        self.offline_finish.remove(&token.agent);
        self.backoff(token.agent,now);
        Ok(())
    }
    pub fn cancel(&mut self,agent:AgentId,now:SimulationTick){
        self.behavior.cancel(agent);self.release_claim(agent);
        self.offline_finish.remove(&agent);self.wake(agent,now);
    }
    pub fn on_materialized(&mut self,agent:AgentId,now:SimulationTick){
        self.cancel(agent,now);self.behavior.materialized(agent);
    }
    pub fn on_dematerialized(&mut self,agent:AgentId,now:SimulationTick){
        self.cancel(agent,now);self.behavior.dematerialized(agent);
    }
    pub fn tick(&mut self,now:SimulationTick,tick_micros:u64,registry:&mut AgentRegistry,
        max_work:usize) {
        self.tick_filtered(now,tick_micros,registry,max_work,|_|false,|_,_,_|true)
    }
    /// Quest schedule locks suspend autonomous decisions without deleting
    /// persistent state or consuming a pending action completion.
    pub fn tick_filtered(&mut self,now:SimulationTick,tick_micros:u64,registry:&mut AgentRegistry,
        max_work:usize,mut locked:impl FnMut(AgentId)->bool,
        mut claim_allowed:impl FnMut(AgentId,TerrainId,TaskId)->bool) {
        if max_work==0{return}
        self.terrains.reap(now,|id|registry.get(id).is_some_and(|r|r.life.is_alive()));
        // Bounded logical work: advance needs analytically since the last
        // evaluated tick, so distant NPCs do not depend on frame rate.
        // Keep only the earliest max_work deadlines. A 100k-agent world
        // must not allocate/sort the entire ready set on every tick.
        let mut heap=std::collections::BinaryHeap::<(SimulationTick,AgentId)>::new();
        for (&id,&due) in &self.next_decision {
            if due>now{continue}
            let rank=(due,id);
            if heap.len()<max_work{heap.push(rank);}
            else if heap.peek().is_some_and(|worst|rank<*worst) {
                heap.pop();heap.push(rank);
            }
        }
        let mut due=heap.into_vec();
        due.sort_unstable();
        for (_,id) in due {
            self.next_decision.remove(&id);
            if locked(id){
                self.next_decision.insert(id,SimulationTick::new(now.get().saturating_add(1)));
                continue;
            }
            let Some(agent)=registry.get(id).cloned().filter(|r|r.life.is_alive()) else {
                self.clear(id);continue;
            };
            let _=self.needs.advance(&agent,now,tick_micros);
            if let Some(ticket)=self.behavior.ticket(id).cloned(){
                if matches!(ticket.status,ActionStatus::Active|ActionStatus::Pending) {
                    let finished=if ticket.due<=now {
                        let _=self.fail(ticket.token,ActionFailure::Timeout,now);
                        true
                    } else if self.offline_finish.get(&id).is_some_and(|t|*t<=now) {
                        let _=self.complete(ticket.token,now);
                        true
                    } else {
                        self.next_decision.insert(id, self.offline_finish.get(&id).copied().unwrap_or(ticket.due));
                        false
                    };
                    if finished {
                        if let Some(record)=registry.get(id).cloned() {
                            if record.intent.is_some_and(|intent|intent.action==ticket.action) {
                                let _=registry.set_intent(id,record.revision,None);
                            }
                            if let Some(current)=registry.get(id).cloned(){
                                if current.task==ticket.task && ticket.task.is_some(){
                                    let _=registry.set_task(id,current.revision,None);
                                }
                            }
                        }
                    }
                    continue;
                }
            }
            if self.retry_after.get(&id).is_some_and(|until|*until>now){
                self.next_decision.insert(id,self.retry_after[&id]);continue;
            }
            let Some(programs)=self.programs.get(&agent.archetype).cloned()else{
                self.next_decision.insert(id,SimulationTick::new(now.get().saturating_add(10)));
                continue;
            };
            let context=self.contexts.get(&id).cloned().unwrap_or_default();
            let requested=self.requested.get(&id).copied();
            let previous=self.selector.current(id).map(|g|g.id);
            let defs:Vec<_>=programs.iter().map(|p|p.goal.clone()).collect();
            let chosen=self.selector.evaluate(id,now,&defs,self.needs.state(id),&context,
                |goal|requested.is_none_or(|wanted|wanted==goal));
            if previous!=chosen {self.cancel(id,now);}
            let Some(goal)=chosen else {self.next_decision.insert(id,SimulationTick::new(now.get().saturating_add(10)));continue;};
            let Some(program)=programs.iter().find(|p|p.goal.id==goal)else{continue};
            let facts=self.facts.get(&id).cloned().unwrap_or_default();
            let revision=self.fact_revision.get(&id).copied().unwrap_or_default();
            let actions:Vec<_>=program.actions.iter().filter(|action|{
                if agent.life!=LifeState::Active && action.online_only{return false}
                if self.blocked_actions.get(&id).and_then(|b|b.get(&action.id)).is_some_and(|until|*until>now){return false}
                if action.needs_claim && !self.terrains.offers(&agent,now,context.threat).iter().any(|(terrain,job,_)|
                    self.terrains.get(*terrain).is_some_and(|t|t.jobs.iter().any(|j|j.id==*job&&j.action==action.id))) {
                    return false
                }
                true
            }).cloned().collect();
            let result=self.planner.plan(goal,revision,&facts,&program.desired,&actions,PlannerLimits::default());
            let Some(action_id)=result.next() else {
                self.next_decision.insert(id,SimulationTick::new(now.get().saturating_add(10)));
                continue;
            };
            let Some(action)=actions.iter().find(|a|a.id==action_id)else{continue};
            let execution=if agent.life==LifeState::Active {ActionExecution::Online}else{ActionExecution::Offline};
            if execution==ActionExecution::Offline && action.online_only {
                self.next_decision.insert(id,SimulationTick::new(now.get().saturating_add(10)));continue;
            }
            let mut claim=None;
            if action.needs_claim {
                for (terrain,job,_) in self.terrains.offers(&agent,now,context.threat) {
                    if !claim_allowed(id,terrain,job){continue}
                    if self.terrains.get(terrain).is_some_and(|t|t.jobs.iter().any(|j|j.id==job&&j.action==action_id)) {
                        if let Ok(lease)=self.terrains.claim(&agent,terrain,job,now,action.cost as u64+10,context.threat){
                            claim=Some(lease);
                            break;
                        }
                    }
                }
                if claim.is_none(){self.backoff(id,now);continue}
            }
            let time=action.cost.max(1) as u64;
            let timeout=time.saturating_mul(4).max(10);
            let token=match self.behavior.request(id,action_id,Some(goal),claim.map(|l|l.job),
                None,execution,now,timeout){
                Ok(token)=>token,
                Err(_)=>{self.release_claim(id);self.backoff(id,now);continue;}
            };
            if let Some(lease)=claim {
                if registry.set_task(id,agent.revision,Some(lease.job)).is_err(){
                    self.cancel(id,now);self.backoff(id,now);continue;
                }
            }
            if let Some(current)=registry.get(id).cloned() {
                let _=registry.set_intent(id,current.revision,Some(AgentIntent{action:action_id,cursor:0}));
            }
            if execution==ActionExecution::Offline {
                let _=self.behavior.start(token,now);
                self.offline_finish.insert(id,SimulationTick::new(now.get().saturating_add(time)));
                self.next_decision.insert(id,SimulationTick::new(now.get().saturating_add(time)));
            } else {
                self.next_decision.insert(id,SimulationTick::new(now.get().saturating_add(timeout)));
            }
        }
    }
    fn clear(&mut self,agent:AgentId) {
        self.cancel(agent,SimulationTick::ZERO);
        self.next_decision.remove(&agent);
        self.requested.remove(&agent);self.contexts.remove(&agent);
        self.facts.remove(&agent);self.fact_revision.remove(&agent);
        self.failure_count.remove(&agent);self.retry_after.remove(&agent);self.blocked_actions.remove(&agent);
        self.selector.clear(agent);
    }
    pub fn checkpoint(&self)->CognitionCheckpoint {
        CognitionCheckpoint{terrain:Some(self.terrains.checkpoint()),needs:self.needs.checkpoint(),
            utility:self.selector.checkpoint(),knowledge:self.knowledge.checkpoint(),
            behavior:self.behavior.checkpoint(),programs:self.programs.clone(),facts:self.facts.clone(),
            contexts:self.contexts.clone(),fact_revision:self.fact_revision.clone(),next_decision:self.next_decision.clone(),
            offline_finish:self.offline_finish.clone(),retry_after:self.retry_after.clone(),
            failure_count:self.failure_count.clone(),requested:self.requested.clone(),
            blocked_actions:self.blocked_actions.clone()}
    }
    pub fn restore(saved:CognitionCheckpoint,registry:&AgentRegistry,
        now:SimulationTick,day_ticks:u64)->Result<Self,CognitionError>{
        let mut system=Self::new(day_ticks);
        for (archetype,programs) in saved.programs {system.configure(archetype,programs)?;}
        system.terrains=match saved.terrain {
            Some(data)=>TerrainSystem::restore(data,|id|registry.get(id).cloned(),now)?,
            None=>TerrainSystem::new(day_ticks).map_err(CognitionError::Terrain)?
        };
        system.needs=NeedsSystem::restore(saved.needs,now,|id|registry.get(id).cloned())?;
        system.selector=UtilitySelector::restore(saved.utility,now).ok_or(CognitionError::InvalidPolicy)?;
        system.knowledge=KnowledgeSystem::restore(saved.knowledge,now,
            |id|registry.get(id).is_some_and(|r|r.life.is_alive())).ok_or(CognitionError::InvalidPolicy)?;
        system.behavior=BehaviorBridge::restore(saved.behavior,now).ok_or(CognitionError::InvalidPolicy)?;
        let valid=|id:&AgentId|registry.get(*id).is_some_and(|r|r.life.is_alive());
        if saved.facts.keys().chain(saved.contexts.keys()).chain(saved.fact_revision.keys()).chain(saved.next_decision.keys())
            .chain(saved.offline_finish.keys()).chain(saved.requested.keys())
            .any(|id|!valid(id)){return Err(CognitionError::MissingAgent)}
        if saved.contexts.values().any(|context|!context.valid()) {
            return Err(CognitionError::InvalidPolicy)
        }
        system.facts=saved.facts;system.contexts=saved.contexts;
        system.fact_revision=saved.fact_revision;
        system.next_decision=saved.next_decision;system.offline_finish=saved.offline_finish;
        system.retry_after=saved.retry_after;system.failure_count=saved.failure_count;
        system.requested=saved.requested;system.blocked_actions=saved.blocked_actions;
        Ok(system)
    }
}
