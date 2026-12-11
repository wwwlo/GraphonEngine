//! Validated action graphs with transferable runtime state shared by logical and World hosts.
use crate::{BehaviorGraph, BgPlan, BgRuntime, BgRuntimeSave, BgFrame, BgHost, BgInput, BgEvent, BgValue};
use glam::Vec3;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortableActionError { Unsupported, InvalidGraph, InvalidContext, NoCommand }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortableActionOutcome { Pending, Advanced }

/// The host is a command collector, not a second owner of game state.
pub struct PortableActionPlan {
    graph: BehaviorGraph,
    plan: BgPlan,
}
impl PortableActionPlan {
    pub fn compile(graph: BehaviorGraph) -> Result<Self, PortableActionError> {
        if graph.version != crate::BG_VERSION || graph.nodes.len()>64 || graph.edges.len()>128 ||
            graph.vars.len()>64 || !graph.inputs.is_empty() || !graph.outputs.is_empty()
            || graph.vars.iter().any(|v| !portable_value(&v.value)) {
            return Err(PortableActionError::Unsupported);
        }
        let allowed=["on-update","on-start","alife-get-intent","alife-advance-action",
                     "alife-agent-id","alife-get-goal","alife-execution-state",
                     "get-var","set-var","get-var-vec3","set-var-vec3","constant-scalar","add","sequence"];
        if graph.nodes.iter().any(|n|!allowed.contains(&n.kind.as_str())){
            return Err(PortableActionError::Unsupported);
        }
        if graph.nodes.iter().filter(|n|n.kind=="on-update").count()!=1 ||
            graph.nodes.iter().filter(|n|n.kind=="alife-advance-action").count()!=1 {
            return Err(PortableActionError::InvalidGraph);
        }
        let ids:BTreeSet<_>=graph.nodes.iter().map(|n|n.id).collect();
        if ids.len()!=graph.nodes.len(){return Err(PortableActionError::InvalidGraph)}
        // Only bounded acyclic graphs; latent nodes and opaque host state remain unsupported.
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
        let command=graph.nodes.iter().find(|n|n.kind=="alife-advance-action").unwrap().id;
        if plan.exec_outs.keys().any(|(node,_)|*node==command){
            return Err(PortableActionError::Unsupported)
        }
        let compiled=Self{graph,plan};
        // Validate both the initial activation and later updates, including
        // all cooperative slices. Reject exponentially expanding DAGs.
        let mut runtime=compiled.new_runtime();
        for _ in 0..2 {
            let mut completed=false;
            for _ in 0..128 {
                if compiled.advance(&mut runtime,1,"2","3","4","5","0","Abstract")?==PortableActionOutcome::Advanced{
                    completed=true;
                    break;
                }
            }
            if !completed{return Err(PortableActionError::InvalidGraph)}
        }
        Ok(compiled)
    }
    pub fn graph(&self)->&BehaviorGraph{&self.graph}

    pub fn new_runtime(&self)->BgRuntime{
        let mut rt=BgRuntime::from_graph(&self.graph);
        rt.enable_resumable();
        rt
    }

    /// The portable subset has no opaque node locals, async tasks or latent
    /// control flow. Reject these explicitly instead of dropping state.
    pub fn validate_context(&self,save:&BgRuntimeSave)->Result<(),PortableActionError>{
        if !save.pending.is_empty() || !save.locals.is_empty() ||
            save.vars.len()!=self.graph.vars.len() ||
            save.vars.iter().zip(&self.graph.vars).any(|(value,var)|value.ty()!=var.value.ty() || !portable_value(value)){
            return Err(PortableActionError::InvalidContext)
        }
        let continuation=&save.continuation;
        if continuation.nodes.len()>256 || continuation.work.len()>32
            || (!continuation.is_active()&&!continuation.work.is_empty())
            || (continuation.is_active()&&!save.started)
            || continuation.nodes.iter().any(|id|!self.graph.nodes.iter().any(|n|n.id==*id&&
                matches!(n.kind.as_str(),"on-start"|"on-update"|"set-var"|"set-var-vec3"|"sequence"|"alife-advance-action")))
            || continuation.advance.is_some_and(|id|!self.graph.nodes.iter().any(|n|n.id==id&&n.kind=="alife-advance-action")){
            return Err(PortableActionError::InvalidContext)
        }
        Ok(())
    }

    pub fn capture_context(&self,rt:&BgRuntime)->Result<BgRuntimeSave,PortableActionError>{
        if !rt.local.is_empty() || !rt.pending.is_empty() || rt.async_pending_count()!=0
            || (rt.suspend.is_some()&&!rt.resumable) || rt.continuation_invalid{
            return Err(PortableActionError::InvalidContext)
        }
        let save=BgRuntimeSave{vars:rt.vars.clone(),pending:Vec::new(),started:rt.started,
            continuation:rt.continuation.clone(),locals:Vec::new()};
        self.validate_context(&save)?;
        Ok(save)
    }

    pub fn restore_context(&self,rt:&mut BgRuntime,save:&BgRuntimeSave)->Result<(),PortableActionError>{
        self.validate_context(save)?;
        if !rt.local.is_empty() || !rt.pending.is_empty() || rt.async_pending_count()!=0
            || (rt.suspend.is_some()&&!rt.resumable){
            return Err(PortableActionError::InvalidContext)
        }
        rt.enable_resumable();
        rt.vars.clone_from(&save.vars);
        rt.started=save.started;
        rt.continuation=save.continuation.clone();
        rt.continuation_invalid=false;
        rt.suspend=None;
        rt.payloads.clear();
        Ok(())
    }

    pub fn advance(&self,rt:&mut BgRuntime,id:u64,action:&str,token:&str,goal:&str,work:&str,cursor:&str,lod:&str)->Result<PortableActionOutcome,PortableActionError>{
        if id==0||token.is_empty(){return Err(PortableActionError::NoCommand)}
        let before=self.capture_context(rt)?;
        rt.enable_resumable();
        let mut host=LogicalHost{id,action,token,goal,work,cursor,lod,commands:0,invalid:false};
        let frame=BgFrame{dt:0.,play_time:0.,root_plan_uid:self.plan.plan_uid,input:&NoInput,
            events:&[],trace:false,debug:None};
        crate::runtime::tick(&mut host,id,&self.plan,rt,&frame);
        let result=if host.invalid||rt.continuation_invalid{Err(PortableActionError::NoCommand)}
            else if rt.has_continuation()&&host.commands==0{
                self.capture_context(rt).map(|_|PortableActionOutcome::Pending)
            }else if !rt.has_continuation()&&host.commands==1{
                self.capture_context(rt).map(|_|PortableActionOutcome::Advanced)
            }else{Err(PortableActionError::NoCommand)};
        if result.is_err(){self.restore_context(rt,&before)?;}
        result
    }
}
fn portable_value(value:&BgValue)->bool{
    match value{
        BgValue::F32(v)=>v.is_finite(),
        BgValue::Vec3(v)=>v.iter().all(|v|v.is_finite()),
        BgValue::Bool(_)|BgValue::Str(_)=>true,
        BgValue::Entity(_)=>false,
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
    fn counter_graph()->BehaviorGraph{
        serde_yaml_ng::from_str(r#"
version: 2
name: Persistent Counter
vars:
  - { name: count, value: 0.0 }
  - { name: starts, value: 0.0 }
nodes:
  - { id: 1, pos: [0.0, 0.0], kind: on-update }
  - { id: 2, pos: [0.0, 0.0], kind: alife-advance-action }
  - { id: 3, pos: [0.0, 0.0], kind: alife-get-intent }
  - { id: 4, pos: [0.0, 0.0], kind: set-var, params: { var: count } }
  - { id: 5, pos: [0.0, 0.0], kind: get-var, params: { var: count } }
  - { id: 6, pos: [0.0, 0.0], kind: add }
  - { id: 7, pos: [0.0, 0.0], kind: constant-scalar, params: { value: 1.0 } }
  - { id: 8, pos: [0.0, 0.0], kind: on-start }
  - { id: 9, pos: [0.0, 0.0], kind: set-var, params: { var: starts } }
  - { id: 10, pos: [0.0, 0.0], kind: get-var, params: { var: starts } }
  - { id: 11, pos: [0.0, 0.0], kind: add }
edges:
  - { from_node: 1, from_port: 0, to_node: 4, to_port: 0 }
  - { from_node: 4, from_port: 0, to_node: 2, to_port: 0 }
  - { from_node: 3, from_port: 1, to_node: 2, to_port: 1 }
  - { from_node: 6, from_port: 0, to_node: 4, to_port: 1 }
  - { from_node: 5, from_port: 0, to_node: 6, to_port: 0 }
  - { from_node: 7, from_port: 0, to_node: 6, to_port: 1 }
  - { from_node: 8, from_port: 0, to_node: 9, to_port: 0 }
  - { from_node: 11, from_port: 0, to_node: 9, to_port: 1 }
  - { from_node: 10, from_port: 0, to_node: 11, to_port: 0 }
  - { from_node: 7, from_port: 0, to_node: 11, to_port: 1 }
"#).unwrap()
    }

    #[test]
    fn portable_context_persists_and_roundtrips_without_restarting(){
        let plan=PortableActionPlan::compile(counter_graph()).unwrap();
        let mut a=plan.new_runtime();
        let mut b=plan.new_runtime();
        for _ in 0..3{
            plan.advance(&mut a,1,"2","3","4","5","0","Abstract").unwrap();
        }
        plan.advance(&mut b,2,"2","3","4","5","0","Strategic").unwrap();
        assert_eq!(a.vars,vec![BgValue::F32(3.),BgValue::F32(1.)]);
        assert_eq!(b.vars,vec![BgValue::F32(1.),BgValue::F32(1.)]);
        let snapshot=plan.capture_context(&a).unwrap();
        let yaml=serde_yaml_ng::to_string(&snapshot).unwrap();
        let snapshot:BgRuntimeSave=serde_yaml_ng::from_str(&yaml).unwrap();
        let mut restored=plan.new_runtime();
        plan.restore_context(&mut restored,&snapshot).unwrap();
        plan.advance(&mut restored,1,"2","4","4","5","0","Reduced").unwrap();
        assert_eq!(restored.vars,vec![BgValue::F32(4.),BgValue::F32(1.)]);
        let mut invalid=snapshot;
        invalid.vars[0]=BgValue::Bool(true);
        assert_eq!(plan.restore_context(&mut restored,&invalid),Err(PortableActionError::InvalidContext));
        assert_eq!(restored.vars[0],BgValue::F32(4.));
    }

    fn long_counter_graph()->BehaviorGraph{
        let mut graph=counter_graph();
        let template=graph.nodes.iter().find(|n|n.id==4).unwrap().clone();
        let exec_edge=graph.edges.iter().find(|e|e.from_node==4&&e.to_node==2).unwrap().clone();
        let data_edge=graph.edges.iter().find(|e|e.from_node==6&&e.to_node==4).unwrap().clone();
        graph.edges.retain(|e|!(e.from_node==4&&e.to_node==2));
        let mut previous=4;
        for id in 20..60{
            let mut node=template.clone();
            node.id=id;
            graph.nodes.push(node);
            graph.edges.push(crate::BgEdge{from_node:previous,to_node:id,..exec_edge.clone()});
            graph.edges.push(crate::BgEdge{to_node:id,..data_edge.clone()});
            previous=id;
        }
        graph.edges.push(crate::BgEdge{from_node:previous,..exec_edge});
        graph
    }

    #[test]
    fn portable_execution_resumes_exactly_once_after_save_and_handoff(){
        let plan=PortableActionPlan::compile(long_counter_graph()).unwrap();
        let mut runtime=plan.new_runtime();
        assert_eq!(plan.advance(&mut runtime,1,"2","3","4","5","0","Abstract").unwrap(),PortableActionOutcome::Pending);
        let before=plan.capture_context(&runtime).unwrap();
        assert!(before.continuation.is_active());
        assert_eq!(runtime.steps,crate::runtime::BG_PORTABLE_SLICE);
        let yaml=serde_yaml_ng::to_string(&before).unwrap();
        let restored:BgRuntimeSave=serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(restored,before);
        let mut physical=BgRuntime::from_graph(plan.graph());
        plan.restore_context(&mut physical,&restored).unwrap();
        let mut host=LogicalHost{id:91,action:"2",token:"4",goal:"4",work:"5",cursor:"0",lod:"Full",commands:0,invalid:false};
        let frame=BgFrame{dt:0.,play_time:0.,root_plan_uid:plan.plan.plan_uid,input:&NoInput,
            events:&[],trace:false,debug:None};
        crate::runtime::tick(&mut host,91,&plan.plan,&mut physical,&frame);
        assert_eq!(host.commands,1);
        assert!(!physical.has_continuation());
        assert_eq!(physical.vars,vec![BgValue::F32(41.),BgValue::F32(1.)]);
        let mut bad=before;
        bad.continuation.nodes.push(999);
        assert_eq!(plan.restore_context(&mut physical,&bad),Err(PortableActionError::InvalidContext));
    }

    #[test]
    fn sequence_retains_second_branch_after_yield(){
        let mut graph=long_counter_graph();
        let mut sequence=graph.nodes.iter().find(|n|n.id==1).unwrap().clone();
        sequence.id=12;
        sequence.kind="sequence".into();
        graph.nodes.push(sequence);
        let edge=graph.edges.iter_mut().find(|e|e.from_node==1&&e.to_node==4).unwrap();
        edge.to_node=12;
        let edge=graph.edges.iter_mut().find(|e|e.from_node==59&&e.to_node==2).unwrap();
        edge.from_node=12;
        edge.from_port=1;
        graph.edges.push(crate::BgEdge{from_node:12,from_port:0,to_node:4,to_port:0});
        let plan=PortableActionPlan::compile(graph).unwrap();
        let mut runtime=plan.new_runtime();
        assert_eq!(plan.advance(&mut runtime,1,"2","3","4","5","0","Abstract").unwrap(),PortableActionOutcome::Pending);
        assert!(runtime.continuation.nodes.contains(&2));
        assert_eq!(plan.advance(&mut runtime,1,"2","3","4","5","0","Abstract").unwrap(),PortableActionOutcome::Advanced);
        assert_eq!(runtime.vars,vec![BgValue::F32(41.),BgValue::F32(1.)]);
    }

    #[test]
    fn replacement_invocation_discards_unfinished_execution(){
        let plan=PortableActionPlan::compile(long_counter_graph()).unwrap();
        let mut runtime=plan.new_runtime();
        assert_eq!(plan.advance(&mut runtime,1,"2","3","4","5","0","Abstract").unwrap(),PortableActionOutcome::Pending);
        let old_count=match runtime.vars[0]{BgValue::F32(value)=>value,_=>panic!("counter")};
        assert_eq!(plan.advance(&mut runtime,1,"2","4","4","6","0","Abstract").unwrap(),PortableActionOutcome::Pending);
        assert_eq!(runtime.continuation.work,"6");
        assert_eq!(runtime.vars[0],BgValue::F32(old_count+31.));
        assert_eq!(plan.advance(&mut runtime,1,"2","4","4","6","0","Abstract").unwrap(),PortableActionOutcome::Advanced);
        assert_eq!(runtime.vars[0],BgValue::F32(old_count+41.));
    }

    #[test]
    fn portable_graph_accepts_shared_asset_and_rejects_world_nodes(){
        let graph:BehaviorGraph=serde_yaml_ng::from_str(include_str!("../../../assets/behaviors/simulation_action.geb")).unwrap();
        let plan=PortableActionPlan::compile(graph.clone()).unwrap();
        let mut runtime=plan.new_runtime();
        plan.advance(&mut runtime,u64::MAX,"8001","18446744073709551615","8501","123","4","Abstract").unwrap();
        let mut bad=graph.clone();
        bad.nodes[0].kind="translate".into();
        assert!(matches!(PortableActionPlan::compile(bad),Err(PortableActionError::Unsupported)));
        let mut disconnected=graph;
        disconnected.edges.clear();
        assert!(PortableActionPlan::compile(disconnected).is_err());
    }
}
