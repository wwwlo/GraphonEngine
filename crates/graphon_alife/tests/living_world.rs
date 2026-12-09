use graphon_alife::*;
use std::collections::BTreeSet;
use std::time::Duration;
fn region(n:u64)->RegionId{RegionId::new(n).unwrap()}
fn asset(n:u64)->AssetUid{AssetUid::new(n).unwrap()}
fn portal(n:u64,a:u64,b:u64,t:u64)->Portal{Portal{id:PortalId::new(n).unwrap(),from:region(a),to:region(b),exit:[0.;3],entry:[b as f32,0.,0.],travel_ticks:t,allowed_classes:1,danger_cost:0,open:true}}
fn graph()->NavigationGraph{
    let mut g=NavigationGraph::default();
    for n in 1..=3{g.add_region(RegionDefinition{id:region(n),scene:asset(n)}).unwrap();}
    for p in [portal(1,1,2,2),portal(2,2,3,3),portal(3,1,3,10)]{g.add_portal(p).unwrap();}
    g
}
#[test]
fn route_closure_and_disconnected(){
    let mut g=graph();
    assert_eq!(g.route(region(1),region(3),0,0).unwrap().cost,5);
    g.set_open(PortalId::new(2).unwrap(),false).unwrap();
    assert_eq!(g.route(region(1),region(3),0,0).unwrap().cost,10);
    g.set_open(PortalId::new(3).unwrap(),false).unwrap();
    assert_eq!(g.route(region(1),region(3),0,0),Err(NavigationError::Unreachable));
}
fn fixture()->(LivingWorld,AgentId){
    let config=SimulationConfig::try_new(SimulationSettings{enabled:true,..Default::default()}).unwrap();
    let mut registry=AgentRegistry::default();
    let id=registry.spawn(asset(1),region(1),100.).unwrap();
    let mut world=LivingWorld::new(SimulationRuntime::new(config,registry));
    world.navigation=graph();
    for n in 1..=3{world.residency.register(region(n),asset(n)).unwrap();}
    (world,id)
}
#[test]
fn offline_travel_fps_independent(){
    let mut outputs=Vec::new();
    for fps in [30u64,60,144]{
        let(mut w,id)=fixture();w.set_destination(id,region(3),0,0,0).unwrap();
        let mut reports=Vec::new();
        for f in 0..fps{
            let ns=(f+1)*1_000_000_000/fps-f*1_000_000_000/fps;
            w.advance(Duration::from_nanos(ns),&mut SerialExecutor,|_|Action::None,&mut reports).unwrap();
        }
        let record=w.runtime().registry().get(id).unwrap().clone();
        assert_eq!(record.region,region(3));assert_eq!(w.travel(id).unwrap().status,TravelStatus::Arrived);
        assert!(!w.residency.loaded(region(3)));outputs.push((record,w.travel(id).unwrap().clone()));
    }
    assert_eq!(outputs[0],outputs[1]);assert_eq!(outputs[0],outputs[2]);
}
#[derive(Default)]
struct Host{entities:BTreeSet<u64>,next:u64,visible:bool,fail:bool}
impl RegionBackend for Host{
    type Prepared=Vec<u64>;
    fn entity_ids(p:&Self::Prepared)->Vec<u64>{p.clone()}
    fn attach(&mut self,p:Self::Prepared)->Result<(),ResidencyError>{if self.fail||p.iter().any(|e|self.entities.contains(e)){return Err(ResidencyError::Backend)}self.entities.extend(p);Ok(())}
    fn detach(&mut self,ids:&[u64])->Result<(),ResidencyError>{if self.fail||ids.iter().any(|e|!self.entities.contains(e)){return Err(ResidencyError::Backend)}for e in ids{self.entities.remove(e);}Ok(())}
}
impl AgentBackend for Host{
    fn safe_position(&self,a:&AgentRecord)->Option<[f32;3]>{Some(a.position)}
    fn visible(&self,_:RegionId,_:[f32;3])->bool{self.visible}
    fn spawn(&mut self,_:&AgentRecord,_:[f32;3])->Result<EntityBinding,BridgeError>{
        if self.fail{return Err(BridgeError::Backend)}
        self.next+=1;let root=1000+self.next;self.entities.insert(root);Ok(EntityBinding{root,entities:vec![root]})
    }
    fn observe(&self,_:&EntityBinding)->Result<LocalObservation,BridgeError>{Ok(LocalObservation{region:region(1),position:[1.,2.,3.]})}
    fn despawn(&mut self,b:&EntityBinding)->Result<(),BridgeError>{if self.fail{return Err(BridgeError::Backend)}for id in &b.entities{self.entities.remove(id);}Ok(())}
    fn retire(&mut self,b:&EntityBinding)->Result<(),BridgeError>{self.despawn(b)}
}
#[test]
fn region_cycles_pins_stale_tokens_and_rollback(){
    let(mut w,_)=fixture();let mut host=Host::default();
    for i in 0..100{
        let r=region(1+i%2);let t=w.residency.begin(r,ResidencyState::Loading).unwrap();
        w.residency.commit_load(t,vec![1,2],&mut host).unwrap();
        assert_eq!(w.residency.owner(1),Some(r));
        w.residency.pin(r,Pin::Player).unwrap();
        assert_eq!(w.residency.begin(r,ResidencyState::Unloading),Err(ResidencyError::Pinned));
        w.residency.unpin(r,Pin::Player);
        let u=w.residency.begin(r,ResidencyState::Unloading).unwrap();
        host.fail=true;assert_eq!(w.residency.commit_unload(u,&mut host),Err(ResidencyError::Backend));host.fail=false;
        assert!(w.residency.loaded(r));assert_eq!(w.residency.finish_load(t,&[3]),Err(ResidencyError::Stale));
        let u=w.residency.begin(r,ResidencyState::Unloading).unwrap();
        w.residency.commit_unload(u,&mut host).unwrap();assert!(host.entities.is_empty());assert_eq!(w.residency.owner(1),None);
    }
}
#[test]
fn hundred_online_offline_cycles_preserve_authority(){
    let mut registry=AgentRegistry::default();let id=registry.spawn(asset(1),region(1),100.).unwrap();
    registry.set_health(id,0,65.).unwrap();registry.set_task(id,1,Some(TaskId::new(7).unwrap())).unwrap();
    let mut residency=ResidencyRegistry::default();residency.register(region(1),asset(1)).unwrap();
    let t=residency.begin(region(1),ResidencyState::Loading).unwrap();residency.finish_load(t,&[]).unwrap();
    let mut bridge=OnlineBridge::default();let mut host=Host::default();
    for _ in 0..100{
        bridge.materialize(&mut registry,&mut residency,&mut host,id).unwrap();
        let root=bridge.binding(id).unwrap().root;
        assert_eq!(bridge.agent_for(root),Some(id));
        assert_eq!(bridge.materialize(&mut registry,&mut residency,&mut host,id),Err(BridgeError::Duplicate));
        host.visible=true;
        assert_eq!(bridge.dematerialize(&mut registry,&mut residency,&mut host,id),Err(BridgeError::Visible));
        host.visible=false;
        bridge.dematerialize(&mut registry,&mut residency,&mut host,id).unwrap();
        assert!(host.entities.is_empty());assert!(bridge.is_empty());assert_eq!(bridge.agent_for(root),None);
        let r=registry.get(id).unwrap();assert_eq!(r.health,65.);assert_eq!(r.task,Some(TaskId::new(7).unwrap()));assert_eq!(r.life,LifeState::Unmaterialized);
    }
    host.fail=true;assert_eq!(bridge.materialize(&mut registry,&mut residency,&mut host,id),Err(BridgeError::Backend));
    assert_eq!(registry.get(id).unwrap().life,LifeState::Unmaterialized);
}
#[test]
fn lod_hysteresis_dwell_and_unloaded_critical(){
    let id=AgentId::new(1).unwrap();let mut lod=LodController::default();let cfg=LodConfig::default();
    let mut input=LodInput{agent:id,distance:49.,resident:true,critical:false,visible:false,audible:false,override_lod:None};
    let d=lod.classify(cfg,SimulationTick::new(1),&[input]);assert_eq!(d[0].desired,AiLod::Full);lod.confirm(id,AiLod::Full,SimulationTick::new(1));
    input.distance=55.;assert!(lod.classify(cfg,SimulationTick::new(10),&[input]).is_empty());
    input.distance=200.;assert!(lod.classify(cfg,SimulationTick::new(2),&[input]).is_empty());
    assert_eq!(lod.classify(cfg,SimulationTick::new(10),&[input])[0].desired,AiLod::Abstract);
    input.critical=true;input.resident=false;
    assert_eq!(lod.classify(cfg,SimulationTick::new(10),&[input])[0].reason,LodReason::NotResident);
}
