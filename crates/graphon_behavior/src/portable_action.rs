//! Validated, stateless action graphs shared by the logical and World hosts.
use crate::{BehaviorGraph, BgPlan, BgRuntime, BgFrame, BgHost, BgInput, BgEvent, BgValue};
use glam::Vec3;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortableActionError { Unsupported, InvalidGraph, NoCommand }

/// The host is a command collector, not a second owner of game state.
pub struct PortableActionPlan {
    graph: BehaviorGraph,
    plan: BgPlan,
}
impl PortableActionPlan {
    pub fn compile(graph: BehaviorGraph) -> Result<Self, PortableActionError> {
        if graph.version != crate::BG_VERSION || graph.nodes.len()>64 || graph.edges.len()>128 ||
            !graph.vars.is_empty() || !graph.inputs.is_empty() || !graph.outputs.is_empty() {
            return Err(PortableActionError::Unsupported);
        }
        let allowed=["on-update","alife-get-intent","alife-advance-action",
                     "alife-agent-id","alife-get-goal","alife-execution-state"];
        if graph.nodes.iter().any(|n|!allowed.contains(&n.kind.as_str()) || !n.params.is_empty()){
            return Err(PortableActionError::Unsupported);
        }
        if graph.nodes.iter().filter(|n|n.kind=="on-update").count()!=1 ||
            graph.nodes.iter().filter(|n|n.kind=="alife-advance-action").count()!=1 {
            return Err(PortableActionError::InvalidGraph);
        }
        let ids:BTreeSet<_>=graph.nodes.iter().map(|n|n.id).collect();
        if ids.len()!=graph.nodes.len(){return Err(PortableActionError::InvalidGraph)}
        // No loops, delays, local state, external resources or arbitrary calls.
        let mut indegree:BTreeMap<_,usize>=ids.iter().map(|id|(*id,0)).collect();
        let mut outgoing=BTreeMap::<u64,Vec<u64>>::new();
        for edge in &graph.edges{
            if !ids.contains(&edge.from_node){return Err(PortableActionError::InvalidGraph)}
            *indegree.get_mut(&edge.to_node).ok_or(PortableActionError::InvalidGraph)?+=1;
            outgoing.entry(edge.from_node).or_default().push(edge.to_node);
        }
        let mut ready:Vec<_>=indegree.iter().filter_map(|(&id,&n)|(n==0).then_some(id)).collect();
        let mut visited=0;
        while let Some(id)=ready.pop(){
            visited+=1;
            if let Some(edges)=outgoing.get(&id){
                for next in edges{let n=indegree.get_mut(next).unwrap();*n-=1;if *n==0{ready.push(*next);}}
            }
        }
        if visited!=ids.len(){return Err(PortableActionError::InvalidGraph)}
        let mut registry=crate::core_registry();
        for def in crate::simulation_nodes::alife_defs(){registry.register(def);}
        let plan=graph.compile(&registry).map_err(|_|PortableActionError::InvalidGraph)?;
        let compiled=Self{graph,plan};
        // Detect disconnected or incorrectly wired command/token ports before accepting.
        compiled.advance(1,"2","3","4","5","0","Abstract")?;
        Ok(compiled)
    }
    pub fn graph(&self)->&BehaviorGraph{&self.graph}
    pub fn advance(&self,id:u64,action:&str,token:&str,goal:&str,work:&str,cursor:&str,lod:&str)->Result<(),PortableActionError>{
        if id==0||token.is_empty(){return Err(PortableActionError::NoCommand)}
        let mut host=LogicalHost{id,action,token,goal,work,cursor,lod,commands:0,invalid:false};
        let mut rt=BgRuntime::from_graph(&self.graph);
        let frame=BgFrame{dt:0.,play_time:0.,root_plan_uid:self.plan.plan_uid,input:&NoInput,
            events:&[],trace:false,debug:None};
        crate::runtime::tick(&mut host,id,&self.plan,&mut rt,&frame);
        if host.invalid||host.commands!=1{return Err(PortableActionError::NoCommand)}
        Ok(())
    }
}
struct NoInput;
impl BgInput for NoInput{}
struct LogicalHost<'a>{
    id:u64,action:&'a str,token:&'a str,goal:&'a str,work:&'a str,cursor:&'a str,lod:&'a str,
    commands:u8,invalid:bool,
}
impl BgHost for LogicalHost<'_>{
    fn alife_agent_id(&self,id:u64)->String{if id==self.id{id.to_string()}else{String::new()}}
    fn alife_intent(&self,id:u64)->(String,String){if id==self.id{(self.action.into(),self.token.into())}else{Default::default()}}
    fn alife_goal(&self,id:u64)->String{if id==self.id{self.goal.into()}else{String::new()}}
    fn alife_execution_state(&self,id:u64)->(String,String,String,String){
        if id==self.id{("logical".into(),self.lod.into(),self.work.into(),self.cursor.into())}else{Default::default()}
    }
    fn alife_advance_action(&mut self,id:u64,token:&str)->bool{
        if id!=self.id||token!=self.token||self.commands!=0{self.invalid=true;return false}
        self.commands=1;true
    }
    fn post_event(&mut self,_:BgEvent){self.invalid=true;}
    fn entity_position(&self,_:u64)->Option<Vec3>{None}
    fn translate(&mut self,_:u64,_:Vec3){self.invalid=true;}
    fn rotate_deg(&mut self,_:u64,_:Vec3){self.invalid=true;}
    fn set_enabled(&mut self,_:u64,_:bool){self.invalid=true;}
    fn set_position(&mut self,_:u64,_:Vec3){self.invalid=true;}
    fn camera_look_at(&mut self,_:Vec3,_:Vec3){self.invalid=true;}
    fn move_character(&mut self,_:u64,_:Vec3,_:f32,_:f32,_:f32)->Option<bool>{self.invalid=true;None}
    fn spawn_script_object(&mut self,_:&str,_:Vec3,_:bool,_:Option<&str>,_:&BTreeMap<String,BgValue>)->u64{self.invalid=true;0}
    fn spawn_light(&mut self,_:Vec3,_:Vec3,_:f32,_:f32)->u64{self.invalid=true;0}
    fn destroy_entity(&mut self,_:u64){self.invalid=true;}
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn portable_graph_accepts_shared_asset_and_rejects_world_nodes(){
        let graph:BehaviorGraph=serde_yaml_ng::from_str(include_str!("../../../assets/behaviors/simulation_action.geb")).unwrap();
        let plan=PortableActionPlan::compile(graph.clone()).unwrap();
        plan.advance(u64::MAX,"8001","18446744073709551615","8501","123","4","Abstract").unwrap();
        let mut bad=graph.clone();
        bad.nodes[0].kind="translate".into();
        assert!(matches!(PortableActionPlan::compile(bad),Err(PortableActionError::Unsupported)));
        let mut disconnected=graph;
        disconnected.edges.clear();
        assert!(PortableActionPlan::compile(disconnected).is_err());
    }
}
