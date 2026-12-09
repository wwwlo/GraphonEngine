use crate::*;
use std::collections::BTreeMap;
use std::time::Duration;
use serde::{Serialize,Deserialize};

/// World simulation is owned by a logical play session, not a loaded region.
pub struct LivingWorld {
    runtime:SimulationRuntime,
    pub navigation:NavigationGraph,
    pub residency:ResidencyRegistry,
    pub lod:LodController,
    pub spatial:AgentSpatialIndex,
    pub bridge:OnlineBridge,
    travel:BTreeMap<AgentId,OfflineTravel>,
}
#[derive(Clone,Debug,PartialEq)]
pub enum WorldSimulationError { Runtime(RuntimeError), Navigation(NavigationError), Registry(RegistryError), Bridge(BridgeError), Residency(ResidencyError) }
impl From<RuntimeError> for WorldSimulationError{fn from(e:RuntimeError)->Self{Self::Runtime(e)}}
impl From<NavigationError> for WorldSimulationError{fn from(e:NavigationError)->Self{Self::Navigation(e)}}
impl From<RegistryError> for WorldSimulationError{fn from(e:RegistryError)->Self{Self::Registry(e)}}
impl From<BridgeError> for WorldSimulationError{fn from(e:BridgeError)->Self{Self::Bridge(e)}}
impl From<ResidencyError> for WorldSimulationError{fn from(e:ResidencyError)->Self{Self::Residency(e)}}
#[derive(Clone,Debug,Serialize,Deserialize)]
pub struct LivingWorldCheckpoint {
    pub runtime:RuntimeCheckpoint,
    pub regions:Vec<RegionDefinition>,
    pub portals:Vec<Portal>,
    pub travel:Vec<OfflineTravel>,
}
impl LivingWorld {
    pub fn checkpoint(&self)->LivingWorldCheckpoint{
        LivingWorldCheckpoint{runtime:self.runtime.checkpoint(),regions:self.navigation.regions().cloned().collect(),portals:self.navigation.portals().cloned().collect(),travel:self.travel.values().cloned().collect()}
    }
    pub fn restore(saved:LivingWorldCheckpoint)->Result<Self,WorldSimulationError>{
        let mut world=Self::new(SimulationRuntime::restore(saved.runtime)?);
        world.navigation=NavigationGraph::from_definitions(saved.regions,saved.portals)?;
        for r in world.navigation.regions(){world.residency.register(r.id,r.scene)?;}
        for mut t in saved.travel{
            let record=world.runtime.registry().get(t.agent).ok_or(RegistryError::MissingAgent)?;
            if !record.life.is_alive()||t.cursor>t.route.portals.len()||t.class>=64||t.load_permille>1000||t.last_tick>world.runtime.clock().tick()||world.navigation.region(t.route.destination).is_none(){return Err(NavigationError::InvalidRoute.into())}
            if let Some(id)=t.route.portals.get(t.cursor){
                let p=world.navigation.portal(*id).ok_or(NavigationError::InvalidRoute)?;
                if p.from!=record.region||t.progress_units>p.travel_ticks*1000{return Err(NavigationError::InvalidRoute.into())}
            }else if t.progress_units!=0||t.status!=TravelStatus::Arrived{return Err(NavigationError::InvalidRoute.into())}
            t.route.revision=0; // force topology revalidation at next boundary
            if world.travel.insert(t.agent,t).is_some(){return Err(NavigationError::InvalidRoute.into())}
        }
        Ok(world)
    }
    pub fn sync_online<B:AgentBackend>(&mut self,backend:&mut B)->Vec<(AgentId,Result<(),BridgeError>)>{
        let ids:Vec<_>=self.bridge.agents().collect();
        let results=ids.into_iter().map(|id|{
            let alive=self.runtime.registry().get(id).is_some_and(|r|r.life.is_alive());
            let result=if alive{self.bridge.sync_observation(self.runtime.registry_mut(),backend,id)}else{self.bridge.reconcile_death(self.runtime.registry(),&mut self.residency,backend,id)};
            (id,result)
        }).collect();
        for id in self.runtime.registry_mut().take_dirty(){if let Some(r)=self.runtime.registry().get(id).filter(|r|r.life.is_alive()){self.spatial.update(id,r.region,r.position)}else{self.spatial.remove(id);self.lod.forget(id);}}
        results
    }
    pub fn adopt_binding(&mut self,id:AgentId,binding:EntityBinding)->Result<(),BridgeError>{
        self.bridge.adopt_existing(self.runtime.registry(),&mut self.residency,id,binding)
    }
    pub fn mark_dead(&mut self,id:AgentId)->Result<(),RegistryError>{
        let rev=self.runtime.registry().get(id).ok_or(RegistryError::MissingAgent)?.revision;
        self.runtime.apply_owner_command(Command{actor:id,expected_revision:rev,action:Action::SetHealth(0.)})
    }
    pub fn new(runtime:SimulationRuntime)->Self{
        let mut spatial=AgentSpatialIndex::default();
        for r in runtime.registry().records().filter(|r|r.life.is_alive()){spatial.update(r.id,r.region,r.position);}
        Self{runtime,navigation:NavigationGraph::default(),residency:ResidencyRegistry::default(),lod:LodController::default(),spatial,bridge:OnlineBridge::default(),travel:BTreeMap::new()}
    }
    pub fn runtime(&self)->&SimulationRuntime{&self.runtime}
    pub fn runtime_mut(&mut self)->&mut SimulationRuntime{&mut self.runtime}
    pub fn travel(&self,id:AgentId)->Option<&OfflineTravel>{self.travel.get(&id)}
    pub fn set_destination(&mut self,id:AgentId,destination:RegionId,class:u8,danger_weight:u32,load_permille:u16)->Result<(),WorldSimulationError>{
        if load_permille>1000{return Err(NavigationError::InvalidRoute.into())}
        let r=self.runtime.registry().get(id).ok_or(RegistryError::MissingAgent)?;
        if r.life!=LifeState::Unmaterialized{return Err(RegistryError::InvalidLifecycle.into())}
        let route=self.navigation.route(r.region,destination,class,danger_weight)?;
        let mut travel=OfflineTravel::new(id,route,self.runtime.clock().tick(),class,danger_weight);
        travel.load_permille=load_permille;self.travel.insert(id,travel);Ok(())
    }
    pub fn cancel_travel(&mut self,id:AgentId){self.travel.remove(&id);}
    /// Tick observer is invoked after each committed tick, not once per frame.
    /// This preserves time semantics when catch-up executes multiple ticks.
    pub fn advance<E,F>(&mut self,dt:Duration,executor:&mut E,evaluate:F,reports:&mut Vec<TickReport>)->Result<(),WorldSimulationError>
    where E:JobExecutor,F:Fn(&EvaluationJob)->Action+Send+Sync+'static{
        let travel=&mut self.travel;let navigation=&mut self.navigation;let spatial=&mut self.spatial;let lod=&mut self.lod;
        let mut failure=None;
        let result=self.runtime.advance_with_observer(dt,executor,evaluate,reports,|runtime,tick|{
            let registry=runtime.registry_mut();
            let ids:Vec<_>=travel.keys().copied().collect();
            for id in ids {
                let Some(record)=registry.get(id).cloned()else{travel.remove(&id);spatial.remove(id);continue};
                if !record.life.is_alive(){travel.remove(&id);spatial.remove(id);lod.forget(id);continue}
                let state=travel.get_mut(&id).unwrap();
                if record.life!=LifeState::Unmaterialized{state.last_tick=tick;continue}
                let mut next=state.clone();let mut region=record.region;let mut pos=record.position;
                let health=((record.health/record.max_health)*1000.).clamp(0.,1000.) as u16;
                if let Err(e)=next.advance(navigation,&mut region,&mut pos,tick,health,|_|true){failure=Some(WorldSimulationError::Navigation(e));continue}
                if region!=record.region||pos!=record.position{
                    if let Err(e)=registry.set_location(id,record.revision,region,pos){failure=Some(e.into());continue}
                }
                *state=next;spatial.update(id,region,pos);
            }
            // Registry mutations feed the spatial index; no all-agent scan.
            for id in registry.take_dirty(){if let Some(record)=registry.get(id).filter(|r|r.life.is_alive()){spatial.update(id,record.region,record.position)}else{spatial.remove(id);lod.forget(id);}}
        });
        result?;if let Some(e)=failure{return Err(e)}Ok(())
    }
    pub fn apply_lod<B:AgentBackend>(&mut self,config:LodConfig,inputs:&[LodInput],backend:&mut B)->Vec<(AgentId,Result<(),BridgeError>)>{
        let tick=self.runtime.clock().tick();let decisions=self.lod.classify(config,tick,inputs);let mut results=Vec::new();
        for d in decisions{
            let record=self.runtime.registry().get(d.agent);
            if !record.is_some_and(|r|r.life.is_alive()){self.lod.forget(d.agent);continue}
            // Do not activate in the middle of an abstract portal crossing.
            let crossing=self.travel.get(&d.agent).is_some_and(|t|t.progress_units!=0&&t.status!=TravelStatus::Arrived);
            let actual_online=self.bridge.binding(d.agent).is_some();
            let result=if d.desired.online()&&!actual_online{
                if crossing{Err(BridgeError::UnsafePosition)}else{self.bridge.materialize(self.runtime.registry_mut(),&mut self.residency,backend,d.agent)}
            }else if !d.desired.online()&&actual_online{
                self.bridge.dematerialize(self.runtime.registry_mut(),&mut self.residency,backend,d.agent)
            }else{Ok(())};
            if result.is_ok(){
                self.lod.confirm(d.agent,d.desired,tick);
                if d.desired.online(){self.runtime.cancel(d.agent);}else if let Ok(due)=tick.checked_next(){
                    let interval=d.desired.interval_ticks(self.runtime.clock().tick_micros());
                    let _=self.runtime.schedule(ScheduledJob{agent:d.agent,due,priority:0,interval});
                }
            }
            results.push((d.agent,result));
        }results
    }
}
