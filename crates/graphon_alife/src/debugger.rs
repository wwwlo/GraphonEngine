//! Bounded simulation trace and read-only state snapshots. Debugger
//! operates on persistent IDs, never dereferences editor entity pointers.
use crate::{AgentId, AssetUid, AiLod, FactionId, LivingWorld, RegionId, SimulationTick,
    TerritoryRecord};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum DebugStage {
    Scheduler, Navigation, Cognition, Combat, Economy, Population,
    Events, LOD, Materialization, Save, Restore,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TraceRecord {
    pub tick:SimulationTick,
    pub agent:Option<AgentId>,
    pub stage:DebugStage,
    pub code:String,
    pub elapsed_micros:u64,
    pub details:String,
}
#[derive(Clone, Debug, PartialEq)]
pub struct TimingQuantiles {
    pub p50_micros:u64,pub p95_micros:u64,pub p99_micros:u64,
    pub count:usize,
}
#[derive(Clone, Debug, PartialEq)]
pub struct AgentDebugSnapshot {
    pub id:AgentId,
    pub region:RegionId,
    pub faction:Option<FactionId>,
    pub lod:AiLod,
    pub position:[f32;3],
    pub health:f32,
    pub revision:u64,
    pub goal:Option<AssetUid>,
    pub action:Option<AssetUid>,
    pub utility:Vec<crate::ScoreDetail>,
    pub knowledge:Vec<crate::KnownTarget>,
    pub task:Option<crate::TaskId>,
    pub claim:Option<crate::ClaimKey>,
    pub threat:f32,
    pub travel:Option<crate::OfflineTravel>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct WorldDebugSnapshot {
    pub tick:SimulationTick,
    pub agents:Vec<AgentDebugSnapshot>,
    pub territories:Vec<TerritoryRecord>,
    pub faction_scores:Vec<(FactionId,FactionId,i32)>,
    pub markets:Vec<crate::Market>,
    pub event_history:Vec<crate::WorldEvent>,
    pub total_agents:usize,
    pub active_agents:usize,
    pub pending_ticks:u64,
    pub jobs_due:usize,
    pub estimated_agent_bytes:usize,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DebuggerCheckpoint {
    pub selected:Option<AgentId>,
    pub enabled:bool,
    #[serde(default)] pub paused_by_debugger:bool,
    #[serde(default)] pub filter:Option<DebugStage>,
}
pub struct SimulationDebugger {
    state:DebuggerCheckpoint,
    trace:VecDeque<TraceRecord>,
    capacity:usize,
    samples:BTreeMap<DebugStage,VecDeque<u64>>,
    sample_limit:usize,
    dropped:u64,
}
impl Default for SimulationDebugger {
    fn default()->Self {Self::new(2048,512)}
}
impl SimulationDebugger {
    pub fn new(capacity:usize,sample_limit:usize)->Self {
        Self{state:DebuggerCheckpoint::default(),trace:VecDeque::new(),
            capacity,samples:BTreeMap::new(),sample_limit,dropped:0}
    }
    pub fn enable(&mut self,enabled:bool){self.state.enabled=enabled;}
    pub fn enabled(&self)->bool{self.state.enabled}
    pub fn paused_by_debugger(&self)->bool{self.state.paused_by_debugger}
    pub fn set_paused_by_debugger(&mut self,paused:bool){self.state.paused_by_debugger=paused;}
    pub fn select(&mut self,agent:Option<AgentId>){self.state.selected=agent;}
    pub fn set_filter(&mut self,stage:Option<DebugStage>){self.state.filter=stage;}
    pub fn selected(&self)->Option<AgentId>{self.state.selected}
    pub fn dropped(&self)->u64{self.dropped}
    pub fn checkpoint(&self)->DebuggerCheckpoint{self.state.clone()}
    pub fn restore(&mut self,state:DebuggerCheckpoint){self.state=state;self.trace.clear();self.samples.clear();}
    pub fn record(&mut self,record:TraceRecord){
        if !self.state.enabled{return}
        if self.sample_limit>0 {
            let samples=self.samples.entry(record.stage).or_default();
            samples.push_back(record.elapsed_micros);
            while samples.len()>self.sample_limit{samples.pop_front();}
        }
        if self.capacity==0{self.dropped+=1;return}
        self.trace.push_back(record);
        while self.trace.len()>self.capacity{self.trace.pop_front();self.dropped+=1;}
    }
    pub fn trace(&self)->impl DoubleEndedIterator<Item=&TraceRecord> {
        self.trace.iter().filter(|r|self.state.filter.is_none_or(|stage|stage==r.stage))
    }
    pub fn quantiles(&self,stage:DebugStage)->Option<TimingQuantiles>{
        let mut values:Vec<_>=self.samples.get(&stage)?.iter().copied().collect();
        if values.is_empty(){return None}
        values.sort_unstable();
        let percentile=|p:usize|values[((values.len()-1)*p+99)/100];
        Some(TimingQuantiles{p50_micros:percentile(50),p95_micros:percentile(95),
            p99_micros:percentile(99),count:values.len()})
    }
    pub fn snapshot(&self,world:&LivingWorld,region:Option<RegionId>,max_agents:usize)
        ->WorldDebugSnapshot {
        let tick=world.runtime().clock().tick();
        let registry=world.runtime().registry();
        let agents=registry.records().filter(|r|r.life.is_alive()&&region.is_none_or(|id|r.region==id))
            .take(max_agents).map(|r|{
                let memory=world.cognition.knowledge.all(r.id,tick,600);
                let goal=world.cognition.selector.current(r.id).map(|g|g.id);
                let action=world.cognition.active_action(r.id).map(|t|t.action);
                AgentDebugSnapshot{id:r.id,region:r.region,faction:r.faction,
                    lod:world.lod.current(r.id),position:r.position,health:r.health,revision:r.revision,
                    goal,action,utility:world.cognition.selector.diagnostics(r.id).to_vec(),
                    knowledge:memory,task:r.task,claim:r.claim,
                    threat:world.strategic.hazards.get(&r.region).map_or(0.0,|h|h.0),
                    travel:world.travel(r.id).cloned()}
            }).collect();
        let factions:Vec<_>=world.strategic.factions.policies().map(|p|p.id).collect();
        let mut faction_scores=Vec::new();
        for (i,&a) in factions.iter().enumerate(){
            for &b in factions.iter().skip(i+1) {
                faction_scores.push((a,b,world.strategic.factions.standing(a,b)));
            }
        }
        let total_agents=registry.records().filter(|r|r.life.is_alive()).count();
        let active_agents=registry.records().filter(|r|r.life==crate::LifeState::Active).count();
        WorldDebugSnapshot{tick,agents,territories:world.strategic.territories.regions().cloned().collect(),
            faction_scores,markets:world.strategic.economy.markets().cloned().collect(),
            event_history:world.strategic.events.history().cloned().collect(),total_agents,active_agents,
            pending_ticks:world.runtime().metrics().pending_ticks,
            jobs_due:world.runtime().scheduler().due_count(tick),
            estimated_agent_bytes:std::mem::size_of::<crate::AgentRecord>()}
    }
}
