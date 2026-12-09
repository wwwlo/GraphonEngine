//! A-Life Play-session owner. The CPU core never imports World.
use super::*;
use graphon_alife::*;
use serde::{Deserialize,Serialize};
use std::collections::{BTreeMap,BTreeSet};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone,Debug,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AlifeAgentDefinition {
    pub id:AgentId,
    pub prefab:AssetUid,
    pub region:RegionId,
    pub position:[f32;3],
    pub max_health:f32,
    #[serde(default)]
    pub destination:Option<RegionId>,
    #[serde(default)]
    pub class:u8,
}
#[derive(Clone,Debug,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AlifeWorldDefinition {
    pub primary:RegionId,
    pub regions:Vec<RegionDefinition>,
    pub portals:Vec<Portal>,
    pub agents:Vec<AlifeAgentDefinition>,
}
#[derive(Clone,Debug,Serialize,Deserialize)]
pub struct AlifeSave {
    pub logical:LivingWorldCheckpoint,
    pub primary:RegionId,
    pub loaded:Vec<(RegionId,Vec<u64>)>,
    pub bindings:Vec<(AgentId,u64,Vec<u64>)>,
}
pub struct AlifeSession {
    pub living:LivingWorld,
    primary:RegionId,
    navmeshes:BTreeMap<RegionId,Arc<crate::nav::NavMeshData>>,
    static_entities:BTreeMap<RegionId,Vec<u64>>,
    io:Option<crate::background::BackgroundExecutor>,
    pending:BTreeMap<u64,RegionToken>,
    reports:Vec<TickReport>,
    fractional_ns:f64,
    lod_config:LodConfig,
}
impl AlifeSession {
    fn new(living:LivingWorld,primary:RegionId)->Self{
        Self{living,primary,navmeshes:BTreeMap::new(),static_entities:BTreeMap::new(),io:None,pending:BTreeMap::new(),reports:Vec::new(),fractional_ns:0.,lod_config:LodConfig::default()}
    }
    fn mark_loaded(&mut self,region:RegionId,ids:Vec<u64>,nav:Option<Arc<crate::nav::NavMeshData>>)->Result<(),String>{
        let t=self.living.residency.begin(region,ResidencyState::Loading).map_err(|e|format!("{e:?}"))?;
        self.living.residency.finish_load(t,&ids).map_err(|e|format!("{e:?}"))?;
        self.static_entities.insert(region,ids);
        if let Some(nav)=nav{self.navmeshes.insert(region,nav);}
        Ok(())
    }
    fn save(&self)->AlifeSave{
        AlifeSave{logical:self.living.checkpoint(),primary:self.primary,loaded:self.static_entities.iter().map(|(r,ids)|(*r,ids.clone())).collect(),bindings:self.living.bridge.agents().filter_map(|id|self.living.bridge.binding(id).map(|b|(id,b.root,b.entities.clone()))).collect()}
    }
    fn request_load(&mut self,world:&World,region:RegionId)->Result<(),String>{
        let uid=self.living.residency.scene(region).ok_or("unknown A-Life region")?;
        let rel=world.assets.path_of(uid.get()).ok_or("region scene UID not resolved")?.to_owned();
        let path=crate::gltf::resolve_asset_path(&rel).to_string_lossy().to_string();
        let assets=world.assets.clone();
        let token=self.living.residency.begin(region,ResidencyState::Loading).map_err(|e|format!("{e:?}"))?;
        let io=self.io.get_or_insert_with(||crate::background::BackgroundExecutor::new(1,8));
        let key=crate::background::TaskKey::new("alife-region",region.get().to_string(),token.generation);
        match io.try_submit(key,move |cancel|{
            if cancel.is_cancelled(){return Err("cancelled".to_owned())}
            crate::scene::SceneData::load(&path,&assets)
        }){
            Ok(task)=>{self.pending.insert(task,token);Ok(())}
            Err(e)=>{let _=self.living.residency.rollback(token);Err(format!("{e:?}"))}
        }
    }
    fn poll_loads(&mut self,world:&mut World){
        let Some(io)=&self.io else{return};
        for completion in io.drain_ready(){
            let Some(token)=self.pending.remove(&completion.id)else{continue};
            let result=completion.downcast::<Result<crate::scene::SceneData,String>>();
            let prepared=match result{
                Ok(Ok(scene))=>scene,
                Ok(Err(e))=>{let _=self.living.residency.rollback(token);log::warn!("A-Life region load: {e}");continue}
                Err(e)=>{let _=self.living.residency.rollback(token);log::warn!("A-Life region worker: {e:?}");continue}
            };
            // Scene parsing/IO above is off-thread. World construction and
            // all mutation below stay on the owner thread.
            let mut backend=WorldRegionBackend{world,nav:None};
            let result=self.living.residency.commit_load(token,prepared,&mut backend);
            match result{
                Ok(())=>{
                    if let Some(nav)=backend.nav.take(){self.navmeshes.insert(token.region,nav);}
                    self.static_entities.insert(token.region,backend.world.alife_region_entities(token.region,&self.living.residency));
                }
                Err(e)=>{let _=self.living.residency.rollback(token);log::warn!("A-Life region attach: {e:?}");}
            }
        }
    }
    fn unload(&mut self,world:&mut World,region:RegionId)->Result<(),String>{
        if region==self.primary{return Err("primary region is pinned".into())}
        let token=self.living.residency.begin(region,ResidencyState::Unloading).map_err(|e|format!("{e:?}"))?;
        let mut backend=WorldRegionBackend{world,nav:None};
        self.living.residency.commit_unload(token,&mut backend).map_err(|e|format!("{e:?}"))?;
        self.static_entities.remove(&region);self.navmeshes.remove(&region);Ok(())
    }
}
/// Currently supported runtime additive payload: ordinary mesh/group/light
/// scenes. Reject content with unsupported ownership/cleanup BEFORE mutation.
fn supported_scene(scene:&crate::scene::SceneData)->bool{
    scene.cameras.is_empty()&&scene.decals.is_empty()&&scene.audio.is_empty()&&scene.particles.is_empty()
        &&scene.post_volumes.is_empty()&&scene.instances.is_empty()&&scene.objects.iter().all(|o|!o.ragdoll)
}
struct WorldRegionBackend<'a>{world:&'a mut World,nav:Option<Arc<crate::nav::NavMeshData>>}
impl RegionBackend for WorldRegionBackend<'_>{
    type Prepared=crate::scene::SceneData;
    fn entity_ids(s:&Self::Prepared)->Vec<u64>{
        s.objects.iter().map(|o|o.id).chain(s.groups.iter().map(|o|o.id)).chain(s.lights.iter().map(|o|o.id)).collect()
    }
    fn attach(&mut self,scene:Self::Prepared)->Result<(),ResidencyError>{
        if !supported_scene(&scene){return Err(ResidencyError::Backend)}
        let ids=Self::entity_ids(&scene);
        if ids.iter().any(|id|self.world.alife_entity_exists(*id)){return Err(ResidencyError::InvalidEntities)}
        let additive=World::from_scene_in(&scene,&self.world.assets);
        if !additive.physics_joints.is_empty(){return Err(ResidencyError::Backend)}
        let actual=additive.alife_entity_ids();
        if actual.iter().copied().collect::<BTreeSet<_>>()!=ids.iter().copied().collect(){return Err(ResidencyError::InvalidEntities)}
        if scene.navmesh_rel.is_some()&&additive.navmesh.is_none(){return Err(ResidencyError::Backend)}
        self.nav=additive.navmesh.clone();
        let first=self.world.instances.len();
        self.world.adopt_scene_additive(additive);
        if let Some(physics)=self.world.play_physics.as_mut(){
            for o in &self.world.instances[first..]{World::add_play_object_body(&self.world.meshes,physics,o);}
        }
        for id in &ids{
            let assignment=self.world.instances.iter().find(|o|o.id==*id).map(|o|(o.behavior_graph.clone(),o.script_params.clone()))
                .or_else(||self.world.groups.iter().find(|o|o.id==*id).map(|o|(o.behavior_graph.clone(),o.script_params.clone())))
                .or_else(||self.world.lights.iter().find(|o|o.id==*id).map(|o|(o.behavior_graph.clone(),o.script_params.clone())));
            if let Some((uids,params))=assignment{self.world.start_assigned_graphs(*id,uids,&params);}
        }
        Ok(())
    }
    fn detach(&mut self,ids:&[u64])->Result<(),ResidencyError>{
        if ids.iter().any(|id|!self.world.alife_supported_entity(*id)){return Err(ResidencyError::InvalidEntities)}
        self.world.alife_remove_entities(ids);
        Ok(())
    }
}
struct WorldAgentBackend<'a>{world:&'a mut World,primary:RegionId,navmeshes:&'a BTreeMap<RegionId,Arc<crate::nav::NavMeshData>>,regions:BTreeMap<u64,RegionId>}
impl AgentBackend for WorldAgentBackend<'_>{
    fn safe_position(&self,agent:&AgentRecord)->Option<[f32;3]>{
        let nav=self.navmeshes.get(&agent.region)?;
        let p=Vec3::from_array(agent.position);
        let snapped=crate::nav::snap_to_navmesh(nav,p)?;
        (snapped.distance(p)<=2.).then_some(snapped.to_array())
    }
    fn visible(&self,_region:RegionId,position:[f32;3])->bool{
        let delta=Vec3::from_array(position)-self.world.play_cam.pos;
        // Conservative broad camera cone, near safety radius. No occlusion
        // assumption: an unverified point is not considered hidden nearby.
        delta.length_squared()<15.*15.||delta.normalize_or_zero().dot(super::camera::camera_dir(self.world.play_cam.yaw,self.world.play_cam.pitch))>0.
    }
    fn spawn(&mut self,agent:&AgentRecord,position:[f32;3])->Result<EntityBinding,BridgeError>{
        let rel=self.world.assets.path_of(agent.archetype.get()).ok_or(BridgeError::Backend)?.to_owned();
        let disk=crate::gltf::resolve_asset_path(&rel).to_string_lossy().to_string();
        let template=crate::scene::SceneData::load(&disk,&self.world.assets).map_err(|_|BridgeError::Backend)?;
        if !supported_scene(&template){return Err(BridgeError::Backend)}
        let root=self.world.spawn_gameplay_template(&rel,&template,Vec3::from_array(position)).map_err(|_|BridgeError::Backend)?;
        let entities=self.world.prefab_instances.iter().find(|i|i.root_entity==root).map(|i|i.entity_ids.clone()).ok_or(BridgeError::InvalidBinding)?;
        for id in &entities{self.regions.insert(*id,agent.region);}
        // Legacy graphs may declare hp. Persistent state remains the source
        // on activation; a later combat adapter will route all writes.
        self.world.bg_set_var_f32(root,"hp",agent.health);
        Ok(EntityBinding{root,entities})
    }
    fn observe(&self,binding:&EntityBinding)->Result<LocalObservation,BridgeError>{
        let position=self.world.bg_self_pos(binding.root).ok_or(BridgeError::Stale)?;
        Ok(LocalObservation{region:self.regions.get(&binding.root).copied().unwrap_or(self.primary),position:position.to_array()})
    }
    fn despawn(&mut self,binding:&EntityBinding)->Result<(),BridgeError>{
        if binding.entities.iter().any(|id|!self.world.alife_supported_entity(*id)){return Err(BridgeError::InvalidBinding)}
        self.world.alife_remove_entities(&binding.entities);Ok(())
    }
    fn retire(&mut self,binding:&EntityBinding)->Result<(),BridgeError>{
        // Remove behavior/physics representation once. No fabricated loot
        // or ragdoll when the authored prefab has no corpse definition.
        self.world.alife_remove_entities(&binding.entities);Ok(())
    }
}
impl World {
    fn alife_entity_ids(&self)->Vec<u64>{
        self.instances.iter().map(|o|o.id).chain(self.groups.iter().map(|o|o.id)).chain(self.lights.iter().map(|o|o.id)).chain(self.cameras.iter().map(|o|o.id)).chain(self.emitters.iter().map(|o|o.id)).chain(self.particles.iter().map(|o|o.id)).chain(self.decals.iter().map(|o|o.id)).chain(self.post_volumes.iter().map(|o|o.id)).collect()
    }
    fn alife_entity_exists(&self,id:u64)->bool{self.alife_entity_ids().contains(&id)}
    fn alife_supported_entity(&self,id:u64)->bool{self.instances.iter().any(|o|o.id==id)||self.groups.iter().any(|o|o.id==id)||self.lights.iter().any(|o|o.id==id)}
    fn alife_region_entities(&self,region:RegionId,residency:&ResidencyRegistry)->Vec<u64>{self.alife_entity_ids().into_iter().filter(|id|residency.owner(*id)==Some(region)).collect()}
    fn alife_remove_entities(&mut self,ids:&[u64]){
        let set:BTreeSet<_>=ids.iter().copied().collect();
        self.play_bg.retain(|p|!set.contains(&p.entity));
        for id in ids{self.remove_gameplay_object(*id);}
        self.prefab_instances.retain(|p|!p.entity_ids.iter().any(|id|set.contains(id)));
        self.rebuild_prefab_links();
        self.physics_joints.retain(|j|!set.contains(&j.a)&&!set.contains(&j.b));
        self.play_fixed_previous.retain(|id,_|!set.contains(id));
        self.bg_spatial_stamp=f32::NEG_INFINITY;
    }
    pub fn alife_start(&mut self){
        if !self.project.alife.is_enabled()||self.alife_session.is_some(){return}
        let path=self.project_path.parent().unwrap_or(std::path::Path::new(".")).join("alife_world.yaml");
        let text=match std::fs::read_to_string(&path){Ok(t)=>t,Err(e)=>{log::warn!("A-Life {}: {e}",path.display());return}};
        let def:AlifeWorldDefinition=match serde_yaml_ng::from_str(&text){Ok(v)=>v,Err(e)=>{log::warn!("A-Life definitions: {e}");return}};
        if let Err(e)=self.alife_start_definition(def){log::warn!("A-Life start: {e}");}
    }
    pub fn alife_start_definition(&mut self,def:AlifeWorldDefinition)->Result<(),String>{
        if !self.playing||!self.project.alife.is_enabled()||self.alife_session.is_some(){return Err("A-Life requires an opt-in Play session".into())}
        let mut registry=AgentRegistry::default();
        for a in &def.agents{
            let mut r=AgentRecord::new(a.id,a.prefab,a.region,a.max_health);r.position=a.position;
            registry.register(r).map_err(|e|e.to_string())?;
        }
        let mut living=LivingWorld::new(SimulationRuntime::new(self.project.alife,registry));
        living.navigation=NavigationGraph::from_definitions(def.regions.clone(),def.portals).map_err(|e|format!("{e:?}"))?;
        for r in def.regions{living.residency.register(r.id,r.scene).map_err(|e|format!("{e:?}"))?;}
        for a in def.agents{
            if living.navigation.region(a.region).is_none(){return Err("agent references unknown region".into())}
            if let Some(to)=a.destination{living.set_destination(a.id,to,a.class,1,0).map_err(|e|format!("{e:?}"))?;}
        }
        let mut session=AlifeSession::new(living,def.primary);
        session.mark_loaded(def.primary,self.alife_entity_ids(),self.navmesh.clone())?;
        session.living.residency.pin(def.primary,Pin::Player).map_err(|e|format!("{e:?}"))?;
        self.alife_session=Some(session);Ok(())
    }
    pub fn alife_request_region(&mut self,region:RegionId)->Result<(),String>{
        let mut s=self.alife_session.take().ok_or("no A-Life session")?;
        let result=s.request_load(self,region);self.alife_session=Some(s);result
    }
    pub fn alife_unload_region(&mut self,region:RegionId)->Result<(),String>{
        let mut s=self.alife_session.take().ok_or("no A-Life session")?;
        let result=s.unload(self,region);self.alife_session=Some(s);result
    }
    pub fn alife_nav_for(&self,entity:u64)->Option<Arc<crate::nav::NavMeshData>>{
        if let Some(s)=&self.alife_session{
            if let Some(region)=s.living.bridge.agent_for(entity).and_then(|id|s.living.bridge.region(id)).or_else(||s.living.residency.owner(entity)){
                return s.navmeshes.get(&region).cloned()
            }
        }
        self.navmesh.clone()
    }
    pub(super) fn alife_frame(&mut self,dt:f32){
        let Some(mut s)=self.alife_session.take()else{return};
        s.poll_loads(self);
        if dt.is_finite()&&dt>=0.{
            let nanos=f64::from(dt)*1e9+s.fractional_ns;
            if nanos<u64::MAX as f64{
                s.fractional_ns=nanos-nanos.floor();
                let elapsed=Duration::from_nanos(nanos.floor() as u64);
                let mut executor=crate::alife_executor::AlifeBatchExecutor::new(&self.behavior_executor,64);
                if let Err(e)=s.living.advance(elapsed,&mut executor,|_|Action::None,&mut s.reports){log::warn!("A-Life advance: {e:?}");}
            }
        }
        let inputs:Vec<_>=s.living.runtime().registry().records().filter(|r|r.life.is_alive()).map(|r|{
            let distance=Vec3::from_array(r.position).distance(self.play_cam.pos);
            LodInput{agent:r.id,distance,resident:s.living.residency.loaded(r.region),critical:false,visible:false,audible:false,override_lod:None}
        }).collect();
        let regions=s.living.bridge.agents().filter_map(|id|Some((s.living.bridge.binding(id)?.root,s.living.bridge.region(id)?))).collect();
        let mut backend=WorldAgentBackend{world:self,primary:s.primary,navmeshes:&s.navmeshes,regions};
        let _=s.living.apply_lod(s.lod_config,&inputs,&mut backend);
        self.alife_session=Some(s);
    }
    pub(super) fn alife_after_gameplay(&mut self){
        let Some(mut s)=self.alife_session.take()else{return};
        let ids:Vec<_>=s.living.bridge.agents().collect();
        for id in ids{
            if let Some(b)=s.living.bridge.binding(id){
                if !self.alife_entity_exists(b.root){let _=s.living.mark_dead(id);}
                else if let Some(hp)=self.bg_var_f32(b.root,"hp"){
                    if hp.is_finite(){
                        let record=s.living.runtime().registry().get(id).unwrap();
                        let hp=hp.clamp(0.,record.max_health);
                        if record.life.is_alive()&&hp!=record.health{
                            let cmd=Command{actor:id,expected_revision:record.revision,action:Action::SetHealth(hp)};
                            let _=s.living.runtime_mut().apply_owner_command(cmd);
                        }
                    }
                }
            }
        }
        let regions=s.living.bridge.agents().filter_map(|id|Some((s.living.bridge.binding(id)?.root,s.living.bridge.region(id)?))).collect();
        let mut backend=WorldAgentBackend{world:self,primary:s.primary,navmeshes:&s.navmeshes,regions};
        for (_,result) in s.living.sync_online(&mut backend){if let Err(e)=result{log::warn!("A-Life observation: {e:?}");}}
        self.alife_session=Some(s);
    }
    pub(super) fn alife_capture(&self)->Option<AlifeSave>{self.alife_session.as_ref().map(AlifeSession::save)}
    pub(super) fn alife_restore(&mut self,save:AlifeSave)->Result<(),String>{
        let living=LivingWorld::restore(save.logical).map_err(|e|format!("{e:?}"))?;
        let mut s=AlifeSession::new(living,save.primary);
        for (region,ids) in save.loaded{
            if ids.iter().any(|id|!self.alife_entity_exists(*id)){return Err("missing saved region entity".into())}
            let nav=if region==s.primary{self.navmesh.clone()}else{
                let uid=s.living.residency.scene(region).ok_or("unknown saved region")?;
                let rel=self.assets.path_of(uid.get()).ok_or("missing saved region asset")?;
                let scene=crate::scene::SceneData::load(&crate::gltf::resolve_asset_path(rel).to_string_lossy(),&self.assets)?;
                match scene.navmesh_rel{Some(path)=>{
                    let text=std::fs::read_to_string(crate::gltf::resolve_asset_path(&path)).map_err(|e|e.to_string())?;
                    let asset=crate::nav::NavMeshAsset::from_genav_str(&text).map_err(|e|format!("{e}"))?;
                    Some(Arc::new(crate::nav::NavMeshData::from_asset(&asset)?))
                },None=>None}
            };
            s.mark_loaded(region,ids,nav)?;
        }
        s.living.residency.pin(s.primary,Pin::Player).map_err(|e|format!("{e:?}"))?;
        for (id,root,entities) in save.bindings{
            if entities.iter().any(|e|!self.alife_entity_exists(*e)){return Err("missing saved agent entity".into())}
            s.living.adopt_binding(id,EntityBinding{root,entities}).map_err(|e|format!("{e:?}"))?;
        }
        self.alife_session=Some(s);Ok(())
    }
}
