use crate::{AssetUid, RegionId, PortalId, AgentId, SimulationTick};
use serde::{Serialize, Deserialize};
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::cmp::Reverse;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavigationError { Duplicate, MissingRegion, InvalidEdge, Unreachable, Overflow, InvalidRoute }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RegionDefinition { pub id: RegionId, pub scene: AssetUid }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Portal {
    pub id: PortalId,
    pub from: RegionId,
    pub to: RegionId,
    pub exit: [f32;3],
    pub entry: [f32;3],
    pub travel_ticks: u64,
    pub allowed_classes: u64,
    pub danger_cost: u32,
    pub open: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Route {
    pub start: RegionId,
    pub destination: RegionId,
    pub portals: Vec<PortalId>,
    pub revision: u64,
    pub cost: u64,
}

#[derive(Clone, Debug, Default)]
pub struct NavigationGraph {
    regions: BTreeMap<RegionId,RegionDefinition>,
    portals: BTreeMap<PortalId,Portal>,
    outgoing: BTreeMap<RegionId,BTreeSet<PortalId>>,
    revision: u64,
    cache: BTreeMap<(RegionId,RegionId,u8,u32),Route>,
}

impl NavigationGraph {
    pub fn revision(&self)->u64 { self.revision }
    pub fn regions(&self)->impl Iterator<Item=&RegionDefinition>{self.regions.values()}
    pub fn portals(&self)->impl Iterator<Item=&Portal>{self.portals.values()}
    pub fn from_definitions(regions:Vec<RegionDefinition>,portals:Vec<Portal>)->Result<Self,NavigationError>{
        let mut graph=Self::default();
        for r in regions {graph.add_region(r)?;}
        for p in portals {graph.add_portal(p)?;}
        Ok(graph)
    }
    pub fn region(&self,id:RegionId)->Option<&RegionDefinition>{ self.regions.get(&id) }
    pub fn portal(&self,id:PortalId)->Option<&Portal>{ self.portals.get(&id) }
    fn changed(&mut self)->Result<(),NavigationError>{
        self.revision=self.revision.checked_add(1).ok_or(NavigationError::Overflow)?;
        self.cache.clear(); Ok(())
    }
    pub fn add_region(&mut self,region:RegionDefinition)->Result<(),NavigationError>{
        if self.regions.contains_key(&region.id){return Err(NavigationError::Duplicate)}
        self.changed()?; self.regions.insert(region.id,region); Ok(())
    }
    pub fn add_portal(&mut self,portal:Portal)->Result<(),NavigationError>{
        if self.portals.contains_key(&portal.id){return Err(NavigationError::Duplicate)}
        if !self.regions.contains_key(&portal.from)||!self.regions.contains_key(&portal.to){return Err(NavigationError::MissingRegion)}
        if portal.from==portal.to||portal.travel_ticks==0||portal.travel_ticks>u64::MAX/1000||portal.allowed_classes==0||portal.exit.iter().chain(portal.entry.iter()).any(|x|!x.is_finite()){return Err(NavigationError::InvalidEdge)}
        self.changed()?; self.outgoing.entry(portal.from).or_default().insert(portal.id);
        self.portals.insert(portal.id,portal); Ok(())
    }
    pub fn set_open(&mut self,id:PortalId,open:bool)->Result<(),NavigationError>{
        let old=self.portals.get(&id).ok_or(NavigationError::InvalidEdge)?.open;
        if old!=open{self.changed()?;self.portals.get_mut(&id).unwrap().open=open;} Ok(())
    }
    pub fn allowed(p:&Portal,class:u8)->bool{p.open&&class<64&&(p.allowed_classes&(1u64<<class))!=0}
    pub fn route(&mut self,start:RegionId,destination:RegionId,class:u8,danger_weight:u32)->Result<Route,NavigationError>{
        if !self.regions.contains_key(&start)||!self.regions.contains_key(&destination){return Err(NavigationError::MissingRegion)}
        if class>=64{return Err(NavigationError::InvalidEdge)}
        let key=(start,destination,class,danger_weight);
        if let Some(route)=self.cache.get(&key){return Ok(route.clone())}
        let mut queue=BinaryHeap::new();let mut dist=BTreeMap::new();let mut prev=BTreeMap::new();
        dist.insert(start,0u64);queue.push(Reverse((0u64,start)));
        while let Some(Reverse((cost,node)))=queue.pop(){
            if dist.get(&node)!=Some(&cost){continue} if node==destination{break}
            for id in self.outgoing.get(&node).into_iter().flatten(){
                let p=&self.portals[id];if !Self::allowed(p,class){continue}
                let next=cost.checked_add(p.travel_ticks).and_then(|n|n.checked_add(u64::from(p.danger_cost)*u64::from(danger_weight))).ok_or(NavigationError::Overflow)?;
                if dist.get(&p.to).map_or(true,|old|next<*old){
                    dist.insert(p.to,next);prev.insert(p.to,(node,*id));queue.push(Reverse((next,p.to)));
                }
            }
        }
        let cost=*dist.get(&destination).ok_or(NavigationError::Unreachable)?;
        let mut portals=Vec::new();let mut cursor=destination;
        while cursor!=start{let (parent,id)=prev[&cursor];portals.push(id);cursor=parent;}
        portals.reverse();
        let route=Route{start,destination,portals,revision:self.revision,cost};
        if self.cache.len()>=4096{self.cache.clear();}
        self.cache.insert(key,route.clone());Ok(route)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TravelStatus { Moving, Waiting, Arrived, Unreachable }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OfflineTravel {
    pub agent: AgentId,
    pub route: Route,
    pub cursor: usize,
    pub progress_units: u64,
    pub last_tick: SimulationTick,
    pub class:u8,
    pub danger_weight:u32,
    pub load_permille:u16,
    pub status:TravelStatus,
}

impl OfflineTravel {
    pub fn new(agent:AgentId,route:Route,tick:SimulationTick,class:u8,danger_weight:u32)->Self{
        let status=if route.portals.is_empty(){TravelStatus::Arrived}else{TravelStatus::Moving};
        Self{agent,route,cursor:0,progress_units:0,last_tick:tick,class,danger_weight,load_permille:0,status}
    }
    pub fn advance(&mut self,graph:&mut NavigationGraph,region:&mut RegionId,position:&mut [f32;3],tick:SimulationTick,health_permille:u16,can_enter:impl Fn(RegionId)->bool)->Result<(),NavigationError>{
        if tick<self.last_tick||health_permille>1000||self.load_permille>1000||self.cursor>self.route.portals.len(){return Err(NavigationError::InvalidRoute)}
        let delta=tick.get()-self.last_tick.get();
        self.last_tick=tick;
        if matches!(self.status,TravelStatus::Arrived|TravelStatus::Unreachable){return Ok(())}
        let speed=(u128::from(health_permille.max(100))*1000/(1000+u128::from(self.load_permille))).max(1);
        let mut remaining=u128::from(delta)*speed;
        loop {
            let Some(id)=self.route.portals.get(self.cursor).copied() else {self.status=TravelStatus::Arrived;return Ok(())};
            let valid=graph.portal(id).is_some_and(|p|p.from==*region&&NavigationGraph::allowed(p,self.class));
            if !valid|| (self.route.revision!=graph.revision()&&self.progress_units==0){
                match graph.route(*region,self.route.destination,self.class,self.danger_weight){
                    Ok(route)=>{self.route=route;self.cursor=0;self.progress_units=0;continue;}
                    Err(NavigationError::Unreachable)=>{self.status=TravelStatus::Unreachable;return Ok(())}
                    Err(e)=>return Err(e),
                }
            }
            let p=graph.portal(id).ok_or(NavigationError::InvalidRoute)?;
            let required=p.travel_ticks*1000;
            if self.progress_units>required{return Err(NavigationError::InvalidRoute)}
            let step=remaining.min(u128::from(required-self.progress_units));self.progress_units+=step as u64;remaining-=step;
            if self.progress_units<required{self.status=TravelStatus::Moving;return Ok(())}
            if !can_enter(p.to){self.status=TravelStatus::Waiting;return Ok(())}
            *region=p.to;*position=p.entry;self.cursor+=1;self.progress_units=0;
        }
    }
}
