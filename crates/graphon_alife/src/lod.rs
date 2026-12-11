use crate::{AgentId, RegionId, SimulationTick};
use std::collections::{BTreeMap,BTreeSet};
use serde::{Serialize,Deserialize};
#[derive(Clone,Copy,Debug,PartialEq,Eq,PartialOrd,Ord,Serialize,Deserialize)]
pub enum AiLod { Full, Reduced, Abstract, #[serde(alias="Event")] Strategic }
impl AiLod {
    pub fn online(self)->bool{matches!(self,Self::Full|Self::Reduced)}
    pub fn interval_ticks(self, tick_micros:u64)->u64 {
        let micros=match self {Self::Full=>100_000,Self::Reduced=>200_000,Self::Abstract=>1_000_000,Self::Strategic=>10_000_000};
        (micros as u64).div_ceil(tick_micros.max(1)).max(1)
    }
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum LodReason { Distance, Critical, Visible, Audible, Override, NotResident, Budget, Hysteresis, Dwell, ChangeBudget }
#[derive(Clone,Copy,Debug,Serialize,Deserialize)]
#[serde(default,deny_unknown_fields)]
pub struct LodConfig {pub full:f32,pub reduced:f32,pub strategic:f32,#[serde(rename="event",skip_serializing)] _legacy_event:Option<f32>,pub hysteresis:f32,pub dwell_ticks:u64,pub max_online:usize,pub max_changes:usize}
impl Default for LodConfig{fn default()->Self{Self{full:50.,reduced:100.,strategic:500.,_legacy_event:None,hysteresis:10.,dwell_ticks:5,max_online:64,max_changes:8}}}
impl LodConfig{pub fn valid(self)->bool{[self.full,self.reduced,self.strategic,self.hysteresis].iter().all(|n|n.is_finite()&&*n>=0.)&&self.full<self.reduced&&self.reduced<self.strategic&&self.hysteresis<self.full&&self.max_online>0&&self.max_changes>0}}
#[derive(Clone,Copy,Debug)]
pub struct LodInput {pub agent:AgentId,pub distance:f32,pub resident:bool,pub critical:bool,pub visible:bool,pub audible:bool,pub override_lod:Option<AiLod>}
#[derive(Clone,Copy,Debug)]
pub struct LodDecision {pub agent:AgentId,pub previous:AiLod,pub desired:AiLod,pub reason:LodReason}
#[derive(Clone,Copy,Debug)]
pub struct LodAssessment {pub decision:LodDecision,pub allowed:bool}
#[derive(Clone,Copy,Debug,Serialize,Deserialize)]
pub struct LodState {pub agent:AgentId,pub lod:AiLod,pub changed:SimulationTick}
#[derive(Default)]
pub struct LodController {states:BTreeMap<AgentId,(AiLod,SimulationTick)>}
impl LodController {
    pub fn checkpoint(&self)->Vec<LodState>{self.states.iter().map(|(agent,(lod,changed))|LodState{agent:*agent,lod:*lod,changed:*changed}).collect()}
    pub fn restore(states:Vec<LodState>)->Option<Self>{let mut c=Self::default();for s in states{if c.states.insert(s.agent,(s.lod,s.changed)).is_some(){return None}}Some(c)}
    pub fn tracked(&self)->impl Iterator<Item=AgentId>+'_ {self.states.iter().filter(|(_,s)|s.0!=AiLod::Strategic).map(|(id,_)|*id)}
    pub fn current(&self,id:AgentId)->AiLod{self.states.get(&id).map_or(AiLod::Strategic,|s|s.0)}
    /// Commit only after the presentation adapter confirms the transition.
    pub fn confirm(&mut self,id:AgentId,lod:AiLod,tick:SimulationTick){if self.current(id)!=lod{self.states.insert(id,(lod,tick));}}
    pub fn forget(&mut self,id:AgentId){self.states.remove(&id);}
    pub fn assess(&self,config:LodConfig,tick:SimulationTick,inputs:&[LodInput])->Vec<LodAssessment>{
        if !config.valid(){return Vec::new()}
        let mut candidates=inputs.to_vec();candidates.sort_by(|a,b|b.critical.cmp(&a.critical).then_with(||b.visible.cmp(&a.visible)).then_with(||b.audible.cmp(&a.audible)).then_with(||a.distance.total_cmp(&b.distance)).then_with(||a.agent.cmp(&b.agent)));
        let mut online=self.states.values().filter(|s|s.0.online()).count();let mut changes=0usize;let mut result=Vec::new();let mut seen=BTreeSet::new();
        for input in candidates{
            if !seen.insert(input.agent)||!input.distance.is_finite()||input.distance<0.{continue}
            let previous=self.current(input.agent);let d=input.distance;
            let raw=if d<=config.full{AiLod::Full}else if d<=config.reduced{AiLod::Reduced}else if d<=config.strategic{AiLod::Abstract}else{AiLod::Strategic};
            let h=if previous.online(){config.hysteresis}else{0.};
            let mut desired=if d<=config.full+if previous==AiLod::Full{h}else{0.}{AiLod::Full}else if d<=config.reduced+h{AiLod::Reduced}else if d<=config.strategic{AiLod::Abstract}else{AiLod::Strategic};
            let mut reason=if desired==previous&&raw!=previous{LodReason::Hysteresis}else{LodReason::Distance};
            if input.critical{desired=AiLod::Full;reason=LodReason::Critical;}
            else if input.visible{desired=AiLod::Full;reason=LodReason::Visible;}
            else if input.audible{desired=AiLod::Full;reason=LodReason::Audible;}
            else if let Some(lod)=input.override_lod{desired=lod;reason=LodReason::Override;}
            if desired.online()&&!input.resident{desired=AiLod::Abstract;reason=LodReason::NotResident;}
            if !input.critical&&!input.visible&&!input.audible&&desired.online()&&!previous.online()&&online>=config.max_online{desired=AiLod::Abstract;reason=LodReason::Budget;}
            let mut allowed=desired!=previous;
            if allowed&&!input.critical&&!input.visible&&!input.audible&&reason!=LodReason::NotResident&&self.states.get(&input.agent).is_some_and(|s|tick.get().saturating_sub(s.1.get())<config.dwell_ticks){allowed=false;reason=LodReason::Dwell;}
            if allowed&&changes>=config.max_changes{allowed=false;reason=LodReason::ChangeBudget;}
            if allowed{changes+=1;if desired.online()&&!previous.online(){online+=1;}else if previous.online()&&!desired.online(){online=online.saturating_sub(1);}}
            result.push(LodAssessment{decision:LodDecision{agent:input.agent,previous,desired,reason},allowed});
        }result
    }
    pub fn classify(&self,config:LodConfig,tick:SimulationTick,inputs:&[LodInput])->Vec<LodDecision>{
        self.assess(config,tick,inputs).into_iter().filter(|a|a.allowed).map(|a|a.decision).collect()
    }
}
/// Region-local spatial cells. The owner updates only moved agents.
#[derive(Default)]
pub struct AgentSpatialIndex {cells:BTreeMap<(RegionId,i32,i32),BTreeSet<AgentId>>,locations:BTreeMap<AgentId,(RegionId,i32,i32)>}
impl AgentSpatialIndex{
    const CELL:f32=64.;
    fn cell(region:RegionId,p:[f32;3])->(RegionId,i32,i32){(region,(p[0]/Self::CELL).floor() as i32,(p[2]/Self::CELL).floor() as i32)}
    pub fn remove(&mut self,id:AgentId){if let Some(key)=self.locations.remove(&id){if let Some(ids)=self.cells.get_mut(&key){ids.remove(&id);if ids.is_empty(){self.cells.remove(&key);}}}}
    pub fn update(&mut self,id:AgentId,region:RegionId,p:[f32;3]){if p.iter().any(|v|!v.is_finite()){return}let key=Self::cell(region,p);if self.locations.get(&id)==Some(&key){return}self.remove(id);self.locations.insert(id,key);self.cells.entry(key).or_default().insert(id);}
    pub fn query(&self,region:RegionId,p:[f32;3],radius:f32)->Vec<AgentId>{
        if !radius.is_finite()||radius<0.||p.iter().any(|v|!v.is_finite()){return Vec::new()}
        let (_,min_x,min_z)=Self::cell(region,[p[0]-radius,0.,p[2]-radius]);let (_,max_x,max_z)=Self::cell(region,[p[0]+radius,0.,p[2]+radius]);
        self.cells.range((region,min_x,i32::MIN)..=(region,max_x,i32::MAX)).filter(|((_,_,z),_)|*z>=min_z&&*z<=max_z).flat_map(|(_,ids)|ids.iter().copied()).collect()
    }
}

#[cfg(test)]
mod four_level_tests {
    use super::*;
    #[test]
    fn four_levels_and_legacy_event_migration() {
        let config: LodConfig=serde_yaml_ng::from_str("full: 22\nreduced: 32\nstrategic: 110\nevent: 180\nhysteresis: 4\n").unwrap();
        assert!(config.valid());
        assert!(!serde_yaml_ng::to_string(&config).unwrap().contains("event:"));
        assert_eq!(serde_yaml_ng::from_str::<AiLod>("Event").unwrap(), AiLod::Strategic);
        let id=AgentId::new(1).unwrap();
        let lod=LodController::default();
        for (distance, expected) in [(0.,AiLod::Full),(25.,AiLod::Reduced),(60.,AiLod::Abstract),(1000.,AiLod::Strategic)] {
            let input=LodInput{agent:id,distance,resident:true,critical:false,visible:false,audible:false,override_lod:None};
            assert_eq!(lod.assess(config,SimulationTick::new(1),&[input])[0].decision.desired,expected);
        }
    }
}