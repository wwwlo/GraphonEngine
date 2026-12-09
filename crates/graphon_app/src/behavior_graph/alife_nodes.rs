//! Opt-in domain nodes for persistent A-Life agents. No numeric ID is cast
//! through f32: IDs and action-generation tokens use decimal strings.
use graphon_behavior::{
    data_in,data_out,exec_port,BgEvent,BgFrame,BgNode,BgNodeCategory,BgNodeDef,
    BgPort,BgRuntime,BgType,BgValue,EvalCx,ExecCx,EXEC_IN,EXEC_NEXT,
};
use std::sync::Arc;

pub(super) fn alife_defs()->Vec<Arc<dyn BgNodeDef>> {
    vec![
        Arc::new(AlifeRead::new("alife-agent-id","AgentId",Read::Agent)),
        Arc::new(AlifeRead::new("alife-get-need","GetNeed",Read::Need)),
        Arc::new(AlifeRead::new("alife-get-intent","GetIntent",Read::Intent)),
        Arc::new(AlifeRead::new("alife-get-goal","GetGoal",Read::Goal)),
        Arc::new(AlifeRead::new("alife-resolve-target","ResolveTarget",Read::Target)),
        Arc::new(AlifeExec::new("alife-request-goal","RequestGoal",Execute::Goal)),
        Arc::new(AlifeExec::new("alife-claim-job","ClaimJob",Execute::Claim)),
        Arc::new(AlifeExec::new("alife-complete-action","CompleteAction",Execute::Complete)),
        Arc::new(AlifeExec::new("alife-fail-action","FailAction",Execute::Fail)),
        Arc::new(AlifeExec::new("alife-emit-world-event","EmitWorldEvent",Execute::Event)),
        Arc::new(AlifeExec::new("alife-observe-target","ObserveTarget",Execute::Observe)),
        Arc::new(AlifeExec::new("alife-share-knowledge","ShareKnowledge",Execute::Share)),
        Arc::new(OnAlifeAction),
    ]
}
#[derive(Clone,Copy)]
enum Read{Agent,Need,Intent,Goal,Target}
struct AlifeRead{kind:&'static str,title:&'static str,read:Read}
impl AlifeRead{fn new(kind:&'static str,title:&'static str,read:Read)->Self{Self{kind,title,read}}}
impl BgNodeDef for AlifeRead {
    fn kind_id(&self)->&'static str{self.kind}
    fn title(&self)->&'static str{self.title}
    fn category(&self)->BgNodeCategory{BgNodeCategory::Data}
    fn inputs(&self)->&'static [BgPort]{
        const NONE:&[BgPort]=&[];
        const NEED:&[BgPort]=&[data_in("need",BgValue::Str(String::new()))];
        const TARGET:&[BgPort]=&[data_in("AgentId",BgValue::Str(String::new()))];
        match self.read{Read::Need=>NEED,Read::Target=>TARGET,_=>NONE}
    }
    fn outputs(&self)->&'static [BgPort]{
        const ID:&[BgPort]=&[data_out("AgentId",BgType::Str)];
        const NEED:&[BgPort]=&[data_out("urgency",BgType::F32)];
        const INTENT:&[BgPort]=&[data_out("action UID",BgType::Str),data_out("token",BgType::Str)];
        const GOAL:&[BgPort]=&[data_out("goal UID",BgType::Str)];
        const TARGET:&[BgPort]=&[data_out("entity",BgType::Entity),data_out("last known",BgType::Vec3)];
        match self.read{Read::Agent=>ID,Read::Need=>NEED,Read::Intent=>INTENT,Read::Goal=>GOAL,Read::Target=>TARGET}
    }
    fn eval_out(&self,_node:&BgNode,port:u32,cx:&mut EvalCx)->Option<BgValue>{
        match self.read {
            Read::Agent=>(port==0).then(||BgValue::Str(cx.host.alife_agent_id(cx.self_id))),
            Read::Need=>{if port!=0{return None};let need=cx.eval_in_str(0);
                Some(BgValue::F32(cx.host.alife_need(cx.self_id,&need).unwrap_or_default()))},
            Read::Intent=>{
                let (action,token)=cx.host.alife_intent(cx.self_id);
                match port{0=>Some(BgValue::Str(action)),1=>Some(BgValue::Str(token)),_=>None}
            },
            Read::Goal=>(port==0).then(||BgValue::Str(cx.host.alife_goal(cx.self_id))),
            Read::Target=>{
                let id=cx.eval_in_str(0);
                match port{
                    0=>Some(BgValue::Entity(cx.host.alife_resolve_target(cx.self_id,&id))),
                    1=>Some(BgValue::Vec3(cx.host.alife_last_known_position(cx.self_id,&id).unwrap_or_default())),
                    _=>None,
                }
            },
        }
    }
}
#[derive(Clone,Copy)]
enum Execute {Goal,Claim,Complete,Fail,Event,Observe,Share}
struct AlifeExec{kind:&'static str,title:&'static str,exec:Execute}
impl AlifeExec{fn new(kind:&'static str,title:&'static str,exec:Execute)->Self{Self{kind,title,exec}}}
impl BgNodeDef for AlifeExec{
    fn kind_id(&self)->&'static str{self.kind}
    fn title(&self)->&'static str{self.title}
    fn category(&self)->BgNodeCategory{BgNodeCategory::Actions}
    fn inputs(&self)->&'static [BgPort]{
        const GOAL:&[BgPort]=&[EXEC_IN,data_in("goal UID",BgValue::Str(String::new()))];
        const CLAIM:&[BgPort]=&[EXEC_IN,data_in("terrain ID",BgValue::Str(String::new())),
            data_in("job ID",BgValue::Str(String::new())),data_in("TTL ticks",BgValue::F32(100.0))];
        const COMPLETE:&[BgPort]=&[EXEC_IN,data_in("token",BgValue::Str(String::new()))];
        const FAIL:&[BgPort]=&[EXEC_IN,data_in("token",BgValue::Str(String::new())),
            data_in("reason",BgValue::Str(String::new()))];
        const EVENT:&[BgPort]=&[EXEC_IN,data_in("name",BgValue::Str(String::new()))];
        const OBSERVE:&[BgPort]=&[EXEC_IN,data_in("observed entity",BgValue::Entity(0)),
            data_in("source",BgValue::Str(String::new())),
            data_in("confidence",BgValue::F32(1.0))];
        const SHARE:&[BgPort]=&[EXEC_IN,data_in("recipient",BgValue::Entity(0)),
            data_in("target AgentId",BgValue::Str(String::new())),
            data_in("attenuation",BgValue::F32(0.75))];
        match self.exec{
            Execute::Goal=>GOAL,Execute::Claim=>CLAIM,Execute::Complete=>COMPLETE,
            Execute::Fail=>FAIL,Execute::Event=>EVENT,Execute::Observe=>OBSERVE,Execute::Share=>SHARE
        }
    }
    fn outputs(&self)->&'static [BgPort]{
        const OUT:&[BgPort]=&[EXEC_NEXT,exec_port("failure")];OUT
    }
    fn exec(&self,_node:&BgNode,cx:&mut ExecCx){
        let ok=match self.exec{
            Execute::Goal=>{
                let goal=cx.eval_in_str(1);
                cx.host.alife_request_goal(cx.self_id,&goal)
            },
            Execute::Claim=>{
                let terrain=cx.eval_in_str(1);let job=cx.eval_in_str(2);
                let ttl=cx.eval_in_f32(3);
                ttl.is_finite()&&ttl>=1.0&&
                    cx.host.alife_claim_job(cx.self_id,&terrain,&job,ttl.round() as u64)
            },
            Execute::Complete=>{
                let token=cx.eval_in_str(1);
                cx.host.alife_complete_action(cx.self_id,&token)
            },
            Execute::Fail=>{
                let token=cx.eval_in_str(1);let reason=cx.eval_in_str(2);
                cx.host.alife_fail_action(cx.self_id,&token,&reason)
            },
            Execute::Event=>{
                let name=cx.eval_in_str(1);
                cx.host.alife_emit_event(cx.self_id,&name)
            },
            Execute::Observe=>{
                let entity=cx.eval_in_entity(1);let source=cx.eval_in_str(2);
                let confidence=cx.eval_in_f32(3);
                entity!=0&&cx.host.alife_observe_entity(cx.self_id,entity,&source,confidence)
            },
            Execute::Share=>{
                let recipient=cx.eval_in_entity(1);let target=cx.eval_in_str(2);
                let attenuation=cx.eval_in_f32(3);
                recipient!=0&&cx.host.alife_share_knowledge(cx.self_id,recipient,&target,attenuation)
            },
        };
        if ok{cx.next()}else{cx.walk_to(1)}
    }
}
struct OnAlifeAction;
impl BgNodeDef for OnAlifeAction{
    fn kind_id(&self)->&'static str{"on-alife-action"}
    fn title(&self)->&'static str{"On A-Life Action"}
    fn category(&self)->BgNodeCategory{BgNodeCategory::Events}
    fn is_event(&self)->bool{true}
    fn inputs(&self)->&'static [BgPort]{&[]}
    fn outputs(&self)->&'static [BgPort]{
        const OUT:&[BgPort]=&[EXEC_NEXT,data_out("action UID",BgType::Str),data_out("token",BgType::Str)];
        OUT
    }
    fn activates_frame(&self,node:&BgNode,frame:&BgFrame,self_id:u64,rt:&mut BgRuntime)->bool{
        if let Some(event)=frame.events.iter().find(|ev|ev.name=="alife-action-request"&&ev.target==self_id){
            rt.payload_set(node.id,event.clone());true
        }else{false}
    }
    fn eval_out(&self,_node:&BgNode,port:u32,cx:&mut EvalCx)->Option<BgValue>{
        let event=cx.payload::<BgEvent>()?;
        match port{
            1=>Some(BgValue::Str(event.str_of("action").into())),
            2=>Some(BgValue::Str(event.str_of("token").into())),
            _=>None,
        }
    }
}
