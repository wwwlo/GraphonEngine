//! Explicit Simulation mesh quality uses the existing render LOD pin.
//! Authored instance/material values remain untouched.
use super::*;
use graphon_render::simulation_mesh_lod::{select_simulation_mesh_lod,SimulationMeshQuality};

type CacheKey=(u64,Option<u8>,AiLod);
pub(super) type MeshQualityCache=std::cell::RefCell<BTreeMap<CacheKey,Option<u8>>>;

fn quality_mode(lod:AiLod)->Result<SimulationMeshQuality,String>{
    match lod{
        AiLod::Reduced=>Ok(SimulationMeshQuality::Reduced),
        AiLod::Abstract=>Ok(SimulationMeshQuality::Abstract),
        _=>Err("only Reduced/Abstract use a mesh quality pin".into()),
    }
}

fn quality_node(world:&World,node:u64)->Result<&WorldObject,String>{
    let o=world.instances.iter().find(|o|o.id==node).ok_or("missing mesh quality node")?;
    if o.nav_source||o.grass.is_some()||o.scatter.is_some()||world.requires_deformable_pose(node){
        return Err("unsupported Simulation mesh quality representation".into())
    }
    Ok(o)
}

fn validated_lod(world:&World,node:u64,lod:AiLod)->Result<u8,String>{
    let o=quality_node(world,node)?;
    let asset=world.meshes.asset(o.instance.mesh);
    select_simulation_mesh_lod(asset,o.instance.lod_override,quality_mode(lod)?)
        .ok_or_else(||"mesh has no compatible lower authored LOD".into())
}

impl AlifeSession{
    fn set_mesh_quality(&mut self,world:&World,id:AgentId,lod:AiLod)->Result<(),String>{
        let r=self.living.runtime().registry().object(id).ok_or("unknown mesh quality owner")?;
        if r.lifecycle().representation()!=graphon_simulation::RepresentationPhase::Attached
            ||self.living.residency.owner(r.payload().node_uid)!=Some(r.payload().region){
            return Err("mesh quality owner is not resident".into())
        }
        let node=r.payload().node_uid;
        if lod==AiLod::Full{
            self.render_quality.remove(&id);
            return Ok(())
        }
        let selected=validated_lod(world,node,lod)?;
        let o=quality_node(world,node)?;
        let asset=world.meshes.asset(o.instance.mesh);
        let mut cache=self.render_quality_cache.borrow_mut();
        if cache.len()>=4096{cache.clear()}
        cache.insert((asset.generation,o.instance.lod_override,lod),Some(selected));
        self.render_quality.insert(id,lod);
        Ok(())
    }
    pub(super) fn validate_render_quality_node(&self,world:&World,id:AgentId)->Result<(),String>{
        if let Some(lod)=self.render_quality.get(&id){
            let owner=self.living.runtime().registry().object(id).ok_or("missing mesh quality owner")?;
            validated_lod(world,owner.payload().node_uid,*lod)?;
        }
        Ok(())
    }
    pub(super) fn validate_render_quality(&self,world:&World)->Result<(),String>{
        for (id,lod) in &self.render_quality{
            quality_mode(*lod)?;
            let record=self.living.runtime().registry().object(*id).ok_or("missing mesh quality owner")?;
            if !record.lifecycle().existence().is_alive(){return Err("invalid mesh quality owner".into())}
            if self.living.residency.loaded(record.payload().region){
                self.validate_render_quality_node(world,*id)?;
            }else{
                let dormant=self.dormant.get(&record.payload().region).ok_or("missing dormant mesh quality region")?;
                let scene=crate::scene::SceneData::from_ges_str(&dormant.ges,&world.assets)?;
                if !scene.objects.iter().any(|o|o.id==record.payload().node_uid&&!o.nav_source
                    &&o.grass.is_none()&&o.scatter.is_none()){
                    return Err("invalid dormant mesh quality node".into())
                }
                // Validate actual imported geometry during staged region load.
            }
        }
        Ok(())
    }
}

impl World{
    /// Full clears the Simulation pin and restores authored/automatic LOD.
    /// Strategic uses independent rendering detachment, not a fake mesh LOD4.
    pub fn simulation_set_mesh_quality(&mut self,id:AgentId,lod:AiLod)->Result<(),String>{
        let mut s=self.alife_session.take().ok_or("no Simulation LOD session")?;
        let result=s.set_mesh_quality(self,id,lod);
        self.alife_session=Some(s);
        result
    }
    pub fn simulation_mesh_quality(&self,id:AgentId)->Option<AiLod>{
        let s=self.alife_session.as_ref()?;
        s.living.runtime().registry().object(id)?;
        Some(s.render_quality.get(&id).copied().unwrap_or(AiLod::Full))
    }
    pub(crate) fn simulation_render_quality_override(&self,o:&WorldObject)->Option<u8>{
        let authored=o.instance.lod_override;
        let Some(s)=self.alife_session.as_ref()else{return authored};
        if s.render_quality.is_empty(){return authored}
        let Some(id)=s.living.runtime().registry().object_for_node(o.id)else{return authored};
        let Some(lod)=s.render_quality.get(&id).copied()else{return authored};
        if o.nav_source||o.grass.is_some()||o.scatter.is_some()||self.requires_deformable_pose(o.id){
            return authored
        }
        let Ok(mode)=quality_mode(lod)else{return authored};
        let asset=self.meshes.asset(o.instance.mesh);
        let key=(asset.generation,authored,lod);
        let mut cache=s.render_quality_cache.borrow_mut();
        if let Some(selected)=cache.get(&key){return selected.or(authored)}
        let selected=select_simulation_mesh_lod(asset,authored,mode);
        if cache.len()>=4096{cache.clear()}
        cache.insert(key,selected);
        selected.or(authored)
    }
}
