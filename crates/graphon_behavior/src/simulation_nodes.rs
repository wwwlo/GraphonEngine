//! Opt-in domain nodes for persistent A-Life agents. No numeric ID is cast
//! through f32: IDs and action-generation tokens use decimal strings.
use crate::{
    data_in, data_out, exec_port, BgEvent, BgFrame, BgNode, BgNodeCategory, BgNodeDef, BgPort,
    BgRuntime, BgType, BgValue, EvalCx, ExecCx, EXEC_IN, EXEC_NEXT,
};
use std::sync::Arc;

pub fn alife_defs() -> Vec<Arc<dyn BgNodeDef>> {
    vec![
        Arc::new(AlifeRead::new("alife-agent-id", "AgentId", Read::Agent)),
        Arc::new(AlifeRead::new("alife-get-need", "GetNeed", Read::Need)),
        Arc::new(AlifeRead::new(
            "alife-get-intent",
            "GetIntent",
            Read::Intent,
        )),
        Arc::new(AlifeRead::new(
            "alife-execution-state",
            "Simulation Execution State",
            Read::Execution,
        )),
        Arc::new(AlifeRead::new("alife-get-goal", "GetGoal", Read::Goal)),
        Arc::new(AlifeRead::new(
            "alife-resolve-target",
            "ResolveTarget",
            Read::Target,
        )),
        Arc::new(AlifeRead::new("alife-squad", "GetSquad", Read::Squad)),
        Arc::new(AlifeRead::new("alife-faction", "GetFaction", Read::Faction)),
        Arc::new(AlifeRead::new("alife-wallet", "GetWallet", Read::Wallet)),
        Arc::new(AlifeExec::new(
            "alife-request-goal",
            "RequestGoal",
            Execute::Goal,
        )),
        Arc::new(AlifeExec::new(
            "alife-claim-job",
            "ClaimJob",
            Execute::Claim,
        )),
        Arc::new(AlifeExec::new(
            "alife-complete-action",
            "CompleteAction",
            Execute::Complete,
        )),
        Arc::new(AlifeExec::new(
            "alife-set-action-progress",
            "Set Action Progress",
            Execute::Progress,
        )),
        Arc::new(AlifeExec::new(
            "alife-advance-action",
            "Advance Timed Action",
            Execute::Advance,
        )),
        Arc::new(AlifeExec::new(
            "alife-fail-action",
            "FailAction",
            Execute::Fail,
        )),
        Arc::new(AlifeExec::new(
            "alife-emit-world-event",
            "EmitWorldEvent",
            Execute::Event,
        )),
        Arc::new(AlifeExec::new(
            "alife-observe-target",
            "ObserveTarget",
            Execute::Observe,
        )),
        Arc::new(AlifeExec::new(
            "alife-share-knowledge",
            "ShareKnowledge",
            Execute::Share,
        )),
        Arc::new(AlifeExec::new("alife-trade", "Trade", Execute::Trade)),
        Arc::new(AlifeExec::new(
            "alife-complete-quest-task",
            "CompleteQuestTask",
            Execute::QuestComplete,
        )),
        Arc::new(OnAlifeAction),
        Arc::new(OnAlifeActionCancelled),
        Arc::new(OnAlifeWorldEvent),
    ]
}
#[derive(Clone, Copy)]
enum Read {
    Agent,
    Need,
    Intent,
    Goal,
    Target,
    Squad,
    Faction,
    Wallet,
    Execution,
}
struct AlifeRead {
    kind: &'static str,
    title: &'static str,
    read: Read,
}
impl AlifeRead {
    fn new(kind: &'static str, title: &'static str, read: Read) -> Self {
        Self { kind, title, read }
    }
}
impl BgNodeDef for AlifeRead {
    fn kind_id(&self) -> &'static str {
        self.kind
    }
    fn title(&self) -> &'static str {
        self.title
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        const NONE: &[BgPort] = &[];
        const NEED: &[BgPort] = &[data_in("need", BgValue::Str(String::new()))];
        const TARGET: &[BgPort] = &[data_in("AgentId", BgValue::Str(String::new()))];
        match self.read {
            Read::Need => NEED,
            Read::Target => TARGET,
            _ => NONE,
        }
    }
    fn outputs(&self) -> &'static [BgPort] {
        const ID: &[BgPort] = &[data_out("AgentId", BgType::Str)];
        const NEED: &[BgPort] = &[data_out("urgency", BgType::F32)];
        const INTENT: &[BgPort] = &[
            data_out("action UID", BgType::Str),
            data_out("token", BgType::Str),
        ];
        const GOAL: &[BgPort] = &[data_out("goal UID", BgType::Str)];
        const STATE: &[BgPort] = &[
            data_out("mode", BgType::Str),
            data_out("LOD", BgType::Str),
            data_out("work ID", BgType::Str),
            data_out("cursor", BgType::Str),
        ];
        const TARGET: &[BgPort] = &[
            data_out("entity", BgType::Entity),
            data_out("last known", BgType::Vec3),
        ];
        const SQUAD: &[BgPort] = &[
            data_out("SquadId", BgType::Str),
            data_out("leader AgentId", BgType::Str),
            data_out("destination RegionId", BgType::Str),
        ];
        match self.read {
            Read::Agent => ID,
            Read::Need => NEED,
            Read::Intent => INTENT,
            Read::Goal => GOAL,
            Read::Execution => STATE,
            Read::Target => TARGET,
            Read::Squad => SQUAD,
            Read::Faction | Read::Wallet => ID,
        }
    }
    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        match self.read {
            Read::Agent => (port == 0).then(|| BgValue::Str(cx.host.alife_agent_id(cx.self_id))),
            Read::Need => {
                if port != 0 {
                    return None;
                };
                let need = cx.eval_in_str(0);
                Some(BgValue::F32(
                    cx.host.alife_need(cx.self_id, &need).unwrap_or_default(),
                ))
            }
            Read::Intent => {
                let (action, token) = cx.host.alife_intent(cx.self_id);
                match port {
                    0 => Some(BgValue::Str(action)),
                    1 => Some(BgValue::Str(token)),
                    _ => None,
                }
            }
            Read::Goal => (port == 0).then(|| BgValue::Str(cx.host.alife_goal(cx.self_id))),
            Read::Execution => {
                let (mode, lod, work, cursor) = cx.host.alife_execution_state(cx.self_id);
                match port {
                    0 => Some(BgValue::Str(mode)),
                    1 => Some(BgValue::Str(lod)),
                    2 => Some(BgValue::Str(work)),
                    3 => Some(BgValue::Str(cursor)),
                    _ => None,
                }
            }
            Read::Target => {
                let id = cx.eval_in_str(0);
                match port {
                    0 => Some(BgValue::Entity(
                        cx.host.alife_resolve_target(cx.self_id, &id),
                    )),
                    1 => Some(BgValue::Vec3(
                        cx.host
                            .alife_last_known_position(cx.self_id, &id)
                            .unwrap_or_default(),
                    )),
                    _ => None,
                }
            }
            Read::Squad => {
                let (squad, leader, destination) = cx.host.alife_squad_data(cx.self_id);
                match port {
                    0 => Some(BgValue::Str(squad)),
                    1 => Some(BgValue::Str(leader)),
                    2 => Some(BgValue::Str(destination)),
                    _ => None,
                }
            }
            Read::Faction => {
                (port == 0).then(|| BgValue::Str(cx.host.alife_faction_id(cx.self_id)))
            }
            Read::Wallet => {
                (port == 0).then(|| BgValue::Str(cx.host.alife_wallet_balance(cx.self_id)))
            }
        }
    }
}
#[derive(Clone, Copy)]
enum Execute {
    Goal,
    Claim,
    Complete,
    Fail,
    Event,
    Observe,
    Share,
    Trade,
    QuestComplete,
    Progress,
    Advance,
}
struct AlifeExec {
    kind: &'static str,
    title: &'static str,
    exec: Execute,
}
impl AlifeExec {
    fn new(kind: &'static str, title: &'static str, exec: Execute) -> Self {
        Self { kind, title, exec }
    }
}
impl BgNodeDef for AlifeExec {
    fn kind_id(&self) -> &'static str {
        self.kind
    }
    fn title(&self) -> &'static str {
        self.title
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Actions
    }
    fn inputs(&self) -> &'static [BgPort] {
        const GOAL: &[BgPort] = &[EXEC_IN, data_in("goal UID", BgValue::Str(String::new()))];
        const CLAIM: &[BgPort] = &[
            EXEC_IN,
            data_in("terrain ID", BgValue::Str(String::new())),
            data_in("job ID", BgValue::Str(String::new())),
            data_in("TTL ticks", BgValue::F32(100.0)),
        ];
        const COMPLETE: &[BgPort] = &[EXEC_IN, data_in("token", BgValue::Str(String::new()))];
        const PROGRESS: &[BgPort] = &[
            EXEC_IN,
            data_in("token", BgValue::Str(String::new())),
            data_in("cursor", BgValue::Str(String::new())),
        ];
        const FAIL: &[BgPort] = &[
            EXEC_IN,
            data_in("token", BgValue::Str(String::new())),
            data_in("reason", BgValue::Str(String::new())),
        ];
        const EVENT: &[BgPort] = &[EXEC_IN, data_in("name", BgValue::Str(String::new()))];
        const OBSERVE: &[BgPort] = &[
            EXEC_IN,
            data_in("observed entity", BgValue::Entity(0)),
            data_in("source", BgValue::Str(String::new())),
            data_in("confidence", BgValue::F32(1.0)),
        ];
        const SHARE: &[BgPort] = &[
            EXEC_IN,
            data_in("recipient", BgValue::Entity(0)),
            data_in("target AgentId", BgValue::Str(String::new())),
            data_in("attenuation", BgValue::F32(0.75)),
        ];
        const TRADE: &[BgPort] = &[
            EXEC_IN,
            data_in("seller", BgValue::Entity(0)),
            data_in("buyer", BgValue::Entity(0)),
            data_in("ItemInstanceId", BgValue::Str(String::new())),
            data_in("quantity", BgValue::F32(1.0)),
            data_in("currency", BgValue::Str(String::new())),
        ];
        const QUEST: &[BgPort] = &[EXEC_IN, data_in("TaskId", BgValue::Str(String::new()))];
        match self.exec {
            Execute::Goal => GOAL,
            Execute::Claim => CLAIM,
            Execute::Complete | Execute::Advance => COMPLETE,
            Execute::Progress => PROGRESS,
            Execute::Fail => FAIL,
            Execute::Event => EVENT,
            Execute::Observe => OBSERVE,
            Execute::Share => SHARE,
            Execute::Trade => TRADE,
            Execute::QuestComplete => QUEST,
        }
    }
    fn outputs(&self) -> &'static [BgPort] {
        const OUT: &[BgPort] = &[EXEC_NEXT, exec_port("failure")];
        OUT
    }
    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let ok = match self.exec {
            Execute::Goal => {
                let goal = cx.eval_in_str(1);
                cx.host.alife_request_goal(cx.self_id, &goal)
            }
            Execute::Claim => {
                let terrain = cx.eval_in_str(1);
                let job = cx.eval_in_str(2);
                let ttl = cx.eval_in_f32(3);
                ttl.is_finite()
                    && ttl >= 1.0
                    && cx
                        .host
                        .alife_claim_job(cx.self_id, &terrain, &job, ttl.round() as u64)
            }
            Execute::Complete => {
                let token = cx.eval_in_str(1);
                cx.host.alife_complete_action(cx.self_id, &token)
            }
            Execute::Advance => {
                let token = cx.eval_in_str(1);
                cx.host.alife_advance_action(cx.self_id, &token)
            }
            Execute::Progress => {
                let token = cx.eval_in_str(1);
                let cursor = cx.eval_in_str(2);
                cx.host
                    .alife_set_action_progress(cx.self_id, &token, &cursor)
            }
            Execute::Fail => {
                let token = cx.eval_in_str(1);
                let reason = cx.eval_in_str(2);
                cx.host.alife_fail_action(cx.self_id, &token, &reason)
            }
            Execute::Event => {
                let name = cx.eval_in_str(1);
                cx.host.alife_emit_event(cx.self_id, &name)
            }
            Execute::Observe => {
                let entity = cx.eval_in_entity(1);
                let source = cx.eval_in_str(2);
                let confidence = cx.eval_in_f32(3);
                entity != 0
                    && cx
                        .host
                        .alife_observe_entity(cx.self_id, entity, &source, confidence)
            }
            Execute::Share => {
                let recipient = cx.eval_in_entity(1);
                let target = cx.eval_in_str(2);
                let attenuation = cx.eval_in_f32(3);
                recipient != 0
                    && cx
                        .host
                        .alife_share_knowledge(cx.self_id, recipient, &target, attenuation)
            }
            Execute::Trade => {
                let seller = cx.eval_in_entity(1);
                let buyer = cx.eval_in_entity(2);
                let item = cx.eval_in_str(3);
                let quantity = cx.eval_in_f32(4);
                let price = cx.eval_in_str(5);
                let seller = if seller == 0 { cx.self_id } else { seller };
                quantity.is_finite()
                    && quantity >= 1.0
                    && quantity <= 65535.0
                    && cx
                        .host
                        .alife_trade_items(seller, buyer, &item, quantity as u32, &price)
            }
            Execute::QuestComplete => {
                let task = cx.eval_in_str(1);
                cx.host.alife_complete_quest_task(cx.self_id, &task)
            }
        };
        if ok {
            cx.next()
        } else {
            cx.walk_to(1)
        }
    }
}
struct OnAlifeAction;
impl BgNodeDef for OnAlifeAction {
    fn kind_id(&self) -> &'static str {
        "on-alife-action"
    }
    fn title(&self) -> &'static str {
        "On A-Life Action"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Events
    }
    fn is_event(&self) -> bool {
        true
    }
    fn inputs(&self) -> &'static [BgPort] {
        &[]
    }
    fn outputs(&self) -> &'static [BgPort] {
        const OUT: &[BgPort] = &[
            EXEC_NEXT,
            data_out("action UID", BgType::Str),
            data_out("token", BgType::Str),
            data_out("work ID", BgType::Str),
            data_out("cursor", BgType::Str),
        ];
        OUT
    }
    fn activates_frame(
        &self,
        node: &BgNode,
        frame: &BgFrame,
        self_id: u64,
        rt: &mut BgRuntime,
    ) -> bool {
        if let Some(event) = frame
            .events
            .iter()
            .find(|ev| ev.name == "alife-action-request" && ev.target == self_id)
        {
            rt.payload_set(node.id, event.clone());
            true
        } else {
            false
        }
    }
    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let event = cx.payload::<BgEvent>()?;
        match port {
            1 => Some(BgValue::Str(event.str_of("action").into())),
            2 => Some(BgValue::Str(event.str_of("token").into())),
            3 => Some(BgValue::Str(event.str_of("work").into())),
            4 => Some(BgValue::Str(event.str_of("cursor").into())),
            _ => None,
        }
    }
}

/// Subscription IDs are persistent AgentId values; World maps them to the
/// current materialized root entity without losing messages for offline NPCs.
struct OnAlifeWorldEvent;
impl BgNodeDef for OnAlifeWorldEvent {
    fn kind_id(&self) -> &'static str {
        "on-alife-world-event"
    }
    fn title(&self) -> &'static str {
        "On A-Life World Event"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Events
    }
    fn is_event(&self) -> bool {
        true
    }
    fn inputs(&self) -> &'static [BgPort] {
        &[]
    }
    fn outputs(&self) -> &'static [BgPort] {
        const OUT: &[BgPort] = &[
            EXEC_NEXT,
            data_out("class", BgType::Str),
            data_out("EventId", BgType::Str),
            data_out("key", BgType::Str),
        ];
        OUT
    }
    fn activates_frame(
        &self,
        node: &BgNode,
        frame: &BgFrame,
        self_id: u64,
        rt: &mut BgRuntime,
    ) -> bool {
        if let Some(event) = frame
            .events
            .iter()
            .find(|ev| ev.name == "alife-world-event" && ev.target == self_id)
        {
            rt.payload_set(node.id, event.clone());
            true
        } else {
            false
        }
    }
    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let event = cx.payload::<BgEvent>()?;
        match port {
            1 => Some(BgValue::Str(event.str_of("kind").to_string())),
            2 => Some(BgValue::Str(event.str_of("id").to_string())),
            3 => Some(BgValue::Str(event.str_of("key").to_string())),
            _ => None,
        }
    }
}

struct OnAlifeActionCancelled;
impl BgNodeDef for OnAlifeActionCancelled {
    fn kind_id(&self) -> &'static str {
        "on-alife-action-cancelled"
    }
    fn title(&self) -> &'static str {
        "On Action Lease Cancelled"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Events
    }
    fn is_event(&self) -> bool {
        true
    }
    fn inputs(&self) -> &'static [BgPort] {
        &[]
    }
    fn outputs(&self) -> &'static [BgPort] {
        const OUT: &[BgPort] = &[EXEC_NEXT, data_out("token", BgType::Str)];
        OUT
    }
    fn activates_frame(
        &self,
        node: &BgNode,
        frame: &BgFrame,
        self_id: u64,
        rt: &mut BgRuntime,
    ) -> bool {
        if let Some(event) = frame
            .events
            .iter()
            .find(|ev| ev.name == "alife-action-cancelled" && ev.target == self_id)
        {
            rt.payload_set(node.id, event.clone());
            true
        } else {
            false
        }
    }
    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        (port == 1)
            .then(|| {
                cx.payload::<BgEvent>()
                    .map(|event| BgValue::Str(event.str_of("token").into()))
            })
            .flatten()
    }
}
