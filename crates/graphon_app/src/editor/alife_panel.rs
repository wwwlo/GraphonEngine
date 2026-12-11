//! Opt-in A-Life authoring/diagnostics panel. All edits affect .ges
//! authoring data, not a Play-owned LivingWorld. Local undo is bounded.
use super::*;
use graphon_alife::{
    AgentId,AssetCatalog,AssetUid,SceneAlifeAuthoring,SceneAlifeComponent,SceneAlifeNode,
    RegionId,PortalId,TerrainId,SmartObjectId,SpawnerId,QuestConstraint,
    PopulationRule,SmartTerrain,
};
use std::collections::{BTreeMap,BTreeSet};

#[derive(Clone,Default)]
struct PanelState {
    open:bool,
    selected:Option<u64>,
    undo:Vec<SceneAlifeAuthoring>,
    redo:Vec<SceneAlifeAuthoring>,
    preview:bool,
    draft_goal:String,
    draft_region:String,
    draft_agent:String,
    debug_agent:String,
}
impl PanelState {
    fn push_undo(&mut self,old:SceneAlifeAuthoring){
        if self.undo.len()>=64 {self.undo.remove(0);}
        self.undo.push(old);self.redo.clear();
    }
}
fn next_id()->u64{crate::asset_ids::new_uid().max(1)}
fn uid(raw:u64)->AssetUid{AssetUid::new(raw.max(1)).expect("nonzero")}
fn region(raw:u64)->RegionId{RegionId::new(raw.max(1)).expect("nonzero")}
fn scene_node(component:SceneAlifeComponent)->SceneAlifeNode {
    SceneAlifeNode{entity:next_id(),component,tags:BTreeSet::new()}
}
fn label(component:&SceneAlifeComponent)->String {
    match component {
        SceneAlifeComponent::Agent{agent,..}=>format!("Agent {}",agent.get()),
        SceneAlifeComponent::Region{region,..}=>format!("Region {}",region.get()),
        SceneAlifeComponent::Portal{portal,..}=>format!("Portal {}",portal.get()),
        SceneAlifeComponent::SmartTerrain{terrain,..}=>format!("SmartTerrain {}",terrain.get()),
        SceneAlifeComponent::SmartObject{object,..}=>format!("SmartObject {}",object.get()),
        SceneAlifeComponent::PopulationSpawner{rule}=>format!("Spawner {}",rule.id.get()),
        SceneAlifeComponent::QuestConstraint{quest,..}=>format!("Quest {}",quest.get()),
    }
}
fn add(ui:&mut egui::Ui,doc:&mut SceneAlifeAuthoring,state:&mut PanelState){
    ui.menu_button("Create",|ui|{
        let first=doc.components.iter().find_map(|n|match n.component{
            SceneAlifeComponent::Region{region,..}=>Some(region),_=>None,
        }).unwrap_or_else(||region(next_id()));
        if ui.button("AlifeRegion").clicked(){
            let id=region(next_id());
            doc.components.push(scene_node(SceneAlifeComponent::Region{region:id,scene:uid(next_id())}));
            ui.close();
        }
        if ui.button("AlifeAgent").clicked(){
            doc.components.push(scene_node(SceneAlifeComponent::Agent{
                agent:AgentId::new(next_id()).unwrap(),archetype:uid(next_id()),
                region:first,position:[0.0;3],max_health:100.0,
                faction:None,squad:None}));
            ui.close();
        }
        if ui.button("AlifePortal").clicked(){
            doc.components.push(scene_node(SceneAlifeComponent::Portal{
                portal:PortalId::new(next_id()).unwrap(),from:first,to:first,
                marker_in:[0.0;3],marker_out:[0.0;3]}));
            ui.close();
        }
        if ui.button("SmartTerrain").clicked(){
            let id=TerrainId::new(next_id()).unwrap();
            doc.components.push(scene_node(SceneAlifeComponent::SmartTerrain{
                terrain:id,region:first,definition:SmartTerrain{id,region:first,
                    entrance:[0.0;3],exit:[0.0;3],jobs:Vec::new()}}));
            ui.close();
        }
        if ui.button("SmartObject").clicked(){
            doc.components.push(scene_node(SceneAlifeComponent::SmartObject{
                object:SmartObjectId::new(next_id()).unwrap(),region:first,
                asset:uid(next_id()),capacity:1}));
            ui.close();
        }
        if ui.button("PopulationSpawner").clicked(){
            doc.components.push(scene_node(SceneAlifeComponent::PopulationSpawner{
                rule:PopulationRule {
                    id:SpawnerId::new(next_id()).unwrap(),archetype:uid(next_id()),
                    faction:None,region:first,markers:vec![[0.0;3]],capacity:8,target:4,
                    max_global:100,min_cooldown_ticks:30,max_health:100.0,
                    resource:None,max_age_ticks:0,migration_destinations:Vec::new(),
                    prey:None,predator_pressure:0.0,active_window:None,season_days:None,
                }
            }));
            ui.close();
        }
        if ui.button("QuestConstraint").clicked(){
            doc.components.push(scene_node(SceneAlifeComponent::QuestConstraint{
                quest:uid(next_id()),constraint:QuestConstraint::RequirePlayerCompletion,
                owner:None,priority:100,ttl_ticks:600,soft:false}));
            ui.close();
        }
        if let Some(last)=doc.components.last(){state.selected=Some(last.entity)}
    });
}
fn edit_uint(ui:&mut egui::Ui,name:&str,id:&mut u64)->bool {
    ui.horizontal(|ui|{
        ui.label(name);
        ui.add(egui::DragValue::new(id).range(1..=u64::MAX).speed(1.0)).changed()
    }).inner
}
fn edit_vec3(ui:&mut egui::Ui,name:&str,p:&mut [f32;3])->bool {
    let mut changed=false;
    ui.horizontal(|ui|{
        ui.label(name);
        for coord in p {
            changed|=ui.add(egui::DragValue::new(coord).speed(0.1)).changed();
        }
    });
    changed
}
fn inspector(ui:&mut egui::Ui,doc:&mut SceneAlifeAuthoring,selected:Option<u64>){
    let Some(node)=doc.components.iter_mut().find(|n|Some(n.entity)==selected)else{return};
    ui.separator();
    ui.strong(label(&node.component));
    ui.label(format!("Scene entity: {}",node.entity));
    match &mut node.component {
        SceneAlifeComponent::Agent{agent,archetype,region,position,max_health,faction,squad}=>{
            let mut id=agent.get();if edit_uint(ui,"AgentId",&mut id){if let Ok(v)=AgentId::new(id){*agent=v;}}
            let mut id=archetype.get();if edit_uint(ui,"Archetype UID",&mut id){*archetype=uid(id);}
            let mut id=region.get();if edit_uint(ui,"RegionId",&mut id){*region=region_id(id);}
            edit_vec3(ui,"Position",position);
            ui.add(egui::DragValue::new(max_health).range(1.0..=100_000.0).prefix("Max Health "));
            ui.label(format!("Faction: {:?}, Squad: {:?}",faction,squad));
        },
        SceneAlifeComponent::Region{region,scene}=>{
            let mut id=region.get();if edit_uint(ui,"RegionId",&mut id){*region=region_id(id);}
            let mut id=scene.get();if edit_uint(ui,"Scene asset UID",&mut id){*scene=uid(id);}
        },
        SceneAlifeComponent::Portal{portal,from,to,marker_in,marker_out}=>{
            let mut id=portal.get();if edit_uint(ui,"PortalId",&mut id){*portal=PortalId::new(id).unwrap();}
            let mut id=from.get();if edit_uint(ui,"From region",&mut id){*from=region_id(id);}
            let mut id=to.get();if edit_uint(ui,"To region",&mut id){*to=region_id(id);}
            edit_vec3(ui,"Entry",marker_in);edit_vec3(ui,"Exit",marker_out);
        },
        SceneAlifeComponent::SmartTerrain{terrain,region,definition}=>{
            let mut id=terrain.get();if edit_uint(ui,"TerrainId",&mut id){
                *terrain=TerrainId::new(id).unwrap();definition.id=*terrain;
            }
            let mut id=region.get();if edit_uint(ui,"RegionId",&mut id){
                *region=region_id(id);definition.region=*region;
            }
            edit_vec3(ui,"Entrance",&mut definition.entrance);
            edit_vec3(ui,"Exit",&mut definition.exit);
            ui.label(format!("Jobs: {} (configure in SmartTerrain asset)",definition.jobs.len()));
        },
        SceneAlifeComponent::SmartObject{object,region,asset,capacity}=>{
            let mut id=object.get();if edit_uint(ui,"ObjectId",&mut id){*object=SmartObjectId::new(id).unwrap();}
            let mut id=region.get();if edit_uint(ui,"RegionId",&mut id){*region=region_id(id);}
            let mut id=asset.get();if edit_uint(ui,"Asset UID",&mut id){*asset=uid(id);}
            ui.add(egui::DragValue::new(capacity).range(1..=65535).speed(1.0));
        },
        SceneAlifeComponent::PopulationSpawner{rule}=>{
            let mut id=rule.region.get();if edit_uint(ui,"RegionId",&mut id){rule.region=region_id(id);}
            let mut id=rule.archetype.get();if edit_uint(ui,"Archetype UID",&mut id){rule.archetype=uid(id);}
            ui.horizontal(|ui|{
                ui.label("Capacity");ui.add(egui::DragValue::new(&mut rule.capacity).range(1..=100000));
                ui.label("Target");ui.add(egui::DragValue::new(&mut rule.target).range(0..=rule.capacity));
            });
            for (index,marker) in rule.markers.iter_mut().enumerate(){ui.push_id(("alife_spawn_marker",index),|ui|edit_vec3(ui,"Spawn",marker));}
            if ui.button("Add marker").clicked(){rule.markers.push([0.0;3]);}
        },
        SceneAlifeComponent::QuestConstraint{quest,constraint,owner,priority,ttl_ticks,soft}=>{
            let mut id=quest.get();if edit_uint(ui,"Quest UID",&mut id){*quest=uid(id);}
            let mut raw=owner.map_or(0,|id|id.get());
            if edit_uint(ui,"Owner AgentId",&mut raw){*owner=AgentId::new(raw).ok();}
            ui.add(egui::DragValue::new(priority).prefix("Priority "));
            ui.add(egui::DragValue::new(ttl_ticks).range(1..=u64::MAX).prefix("TTL ticks "));
            ui.checkbox(soft,"Soft constraint");
            ui.label(format!("Constraint: {constraint:?}"));
        },
    }
    let mut tags=node.tags.iter().cloned().collect::<Vec<_>>().join(", ");
    ui.horizontal(|ui|{
        ui.label("Tags");
        if ui.text_edit_singleline(&mut tags).changed(){
            node.tags=tags.split(',').map(str::trim).filter(|s|!s.is_empty())
                .map(str::to_string).collect();
        }
    });
}
fn region_id(raw:u64)->RegionId{RegionId::new(raw.max(1)).unwrap()}

pub(crate) fn show(ctx:&egui::Context,world:&mut World,_session:&mut EditorSession){
    if !world.project.alife.is_enabled(){return}
    let id=egui::Id::new("graphon_alife_authoring_panel_v1");
    let mut state:PanelState=ctx.data_mut(|data|data.get_temp(id)).unwrap_or_default();
    if ctx.input(|i|i.modifiers.ctrl&&i.modifiers.shift&&i.key_pressed(egui::Key::A)){
        state.open=!state.open;
    }
    egui::Area::new(egui::Id::new("graphon_alife_panel_toggle"))
        .anchor(egui::Align2::RIGHT_TOP,egui::vec2(-20.0,80.0))
        .show(ctx,|ui|{
            if ui.small_button(if state.open{"A-Life ×"}else{"A-Life"}).clicked(){
                state.open=!state.open;
            }
        });
    if !state.open{
        ctx.data_mut(|data|data.insert_temp(id,state));return
    }
    let mut open=state.open;
    let mut debug_pause=None;
    let mut debug_step=false;
    let mut debug_select=None;
    let mut debug_pin=None;
    egui::Window::new("A-Life — World Authoring")
        .id(egui::Id::new("graphon_alife_panel_window"))
        .open(&mut open).default_size(egui::vec2(460.0,530.0))
        .min_width(330.0).resizable(true).show(ctx,|ui|{
        let current=world.alife_authoring.get_or_insert_with(||SceneAlifeAuthoring::new(uid(next_id())));
        let before=current.clone();
        let mut history_action=false;
        ui.horizontal(|ui|{
            add(ui,current,&mut state);
            if ui.button("Undo").clicked(){
                if let Some(previous)=state.undo.pop(){
                    state.redo.push(current.clone());*current=previous;history_action=true;
                }
            }
            if ui.button("Redo").clicked(){
                if let Some(next)=state.redo.pop(){
                    state.undo.push(current.clone());*current=next;history_action=true;
                }
            }
            ui.checkbox(&mut state.preview,"Preview");
        });
        ui.horizontal(|ui|{
            // Global graph lives in the Debug ribbon.
            let mut labels=super::alife_nameplates::enabled(ctx);
            if ui.checkbox(&mut labels,"Подписи НПС").changed(){super::alife_nameplates::set_enabled(ctx,labels);}
        });
        ui.separator();
        let selection=state.selected;
        egui::ScrollArea::vertical().id_salt("alife_authoring_components").max_height(155.0).show(ui,|ui|{
            for node in &current.components{
                let selected=selection==Some(node.entity);
                if ui.selectable_label(selected,format!("{} · {}",node.entity,label(&node.component))).clicked(){
                    state.selected=Some(node.entity);
                }
            }
        });
        let mut remove=false;
        if state.selected.is_some() && ui.button("Remove selected component").clicked(){remove=true;}
        if remove {
            current.components.retain(|n|Some(n.entity)!=state.selected);
            state.selected=None;
        }
        ui.push_id(("alife_component_inspector",state.selected),|ui|inspector(ui,current,state.selected));
        if state.preview{
            ui.separator();ui.strong("Validation — read only");
            let mut catalog=AssetCatalog::default();
            for node in &current.components{catalog.tag_dictionary.extend(node.tags.iter().cloned());}
            for reference in &current.assets{
                if world.assets.path_of(reference.id.get()).is_some(){
                    catalog.known.insert(reference.id,reference.kind);
                }
            }
            let diagnostics=current.validate(&catalog,None);
            if diagnostics.issues.is_empty(){ui.label("No authoring issues found");}
            else {
                egui::ScrollArea::vertical().id_salt("alife_authoring_validation").max_height(110.0).show(ui,|ui|{
                    for issue in diagnostics.issues.iter().take(64) {
                        ui.colored_label(egui::Color32::YELLOW,
                            format!("{:?}: {}",issue.kind,issue.detail));
                    }
                });
            }
            if let Some(session)=world.alife_session.as_ref(){
                let snapshot=session.living.debugger.snapshot(&session.living,None,128);
                ui.separator();ui.strong("Simulation debugger");
                ui.horizontal(|ui|{
                    let paused=session.living.debugger.paused_by_debugger();
                    if ui.button(if paused{"Resume"}else{"Pause"}).clicked(){debug_pause=Some(!paused);}
                    if ui.button("Step").clicked(){debug_step=true;}
                    if ui.button("Pin selected region").clicked(){
                        if let Some(id)=session.living.debugger.selected(){
                            if let Some(record)=session.living.runtime().registry().get(id){
                                debug_pin=Some(record.region);
                            }
                        }
                    }
                });
                ui.label(format!("Seed: {}, tick: {}, agents: {}, online: {}, due jobs: {}",
                    session.living.runtime().config().seed(),snapshot.tick.get(),
                    snapshot.total_agents,snapshot.active_agents,snapshot.jobs_due));
                ui.horizontal(|ui|{
                    ui.label("AgentId");
                    ui.text_edit_singleline(&mut state.debug_agent);
                    if ui.button("Select").clicked(){
                        debug_select=state.debug_agent.parse::<u64>().ok()
                            .and_then(|id|AgentId::new(id).ok());
                    }
                });
                let selected=session.living.debugger.selected();
                for agent in snapshot.agents.iter().filter(|a|selected.is_none_or(|id|a.id==id)).take(15){
                    ui.label(format!("{} · {:?} · region {} · health {:.1} · goal {:?}",
                        agent.id.get(),agent.lod,agent.region.get(),agent.health,agent.goal));
                    if selected==Some(agent.id){
                        ui.label(format!("Action {:?}, task {:?}, claim {:?}, threat {:.2}",
                            agent.action,agent.task,agent.claim,agent.threat));
                        for score in agent.utility.iter().take(12){
                            ui.label(format!("Utility {:?} {:.3} blocked={}",score.goal,
                                score.score,score.blocked));
                        }
                        for fact in agent.knowledge.iter().take(8){
                            ui.label(format!("Known {:?} confidence {:.2}",fact.target,fact.confidence));
                        }
                    }
                }
                ui.separator();ui.strong("Latency (µs)");
                for stage in [graphon_alife::DebugStage::Scheduler,
                    graphon_alife::DebugStage::Navigation,
                    graphon_alife::DebugStage::Cognition,
                    graphon_alife::DebugStage::Events,
                    graphon_alife::DebugStage::LOD] {
                    if let Some(m)=session.living.debugger.quantiles(stage){
                        ui.label(format!("{stage:?}: p50={} p95={} p99={} n={}",
                            m.p50_micros,m.p95_micros,m.p99_micros,m.count));
                    }
                }
                ui.separator();ui.strong("Trace");
                egui::ScrollArea::vertical().id_salt("alife_simulation_trace").max_height(90.0).show(ui,|ui|{
                    for entry in session.living.debugger.trace().rev().take(30) {
                        ui.small(format!("{} {:?} {} {}",entry.tick.get(),entry.stage,
                            entry.code,entry.details));
                    }
                });
                ui.separator();ui.label(format!("Markets: {}, territories: {}, events: {}",
                    snapshot.markets.len(),snapshot.territories.len(),snapshot.event_history.len()));
            }
        }
        if !history_action && *current!=before{state.push_undo(before);}
        ui.separator();
        ui.small("A-Life is saved in scene .ges. Simulation state belongs to .gesave.");
    });
    if state.preview{let _=world.alife_debug_enable(true);}
    if let Some(paused)=debug_pause{let _=world.alife_debug_pause(paused);}
    if debug_step{let _=world.alife_debug_step();}
    if let Some(agent)=debug_select{let _=world.alife_debug_select(Some(agent));}
    if let Some(region)=debug_pin{let _=world.alife_debug_pin_region(region,true);}
    state.open=open;
    ctx.data_mut(|data|data.insert_temp(id,state));
}

#[cfg(test)]
mod tests {
    use super::*;
    fn collect_text(shape: &egui::Shape, texts: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(t) => texts.push(t.galley.job.text.clone()),
            egui::Shape::Vec(shapes) => {
                for s in shapes { collect_text(s, texts); }
            }
            _ => {}
        }
    }

    #[test]
    fn alife_panel_scroll_areas_have_unique_ids() {
        let ctx = egui::Context::default();
        ctx.options_mut(|opt| opt.warn_on_id_clash = true);
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        world.project = crate::project::ProjectSettings::from_gproj_str(
            "name: A-Life UI Test\nalife:\n  enabled: true\n",
        ).unwrap();
        world.alife_authoring = None;
        world.playing = true;
        let def: crate::world::alife::AlifeWorldDefinition = serde_yaml_ng::from_str(
            "primary: 1\nregions: [{id: 1, scene: 1}]\nportals: []\nagents: []\n",
        ).unwrap();
        world.alife_start_definition(def).unwrap();
        let mut doc = SceneAlifeAuthoring::new(uid(1));
        doc.components.push(SceneAlifeNode {entity: 123, component: SceneAlifeComponent::Region {region: region(1), scene: uid(1)}, tags: BTreeSet::new()});
        // Exercise all three scroll areas: components, validation and trace.
        doc.version = 0;
        world.alife_authoring = Some(doc);
        let mut session = crate::editor::test_session();
        ctx.data_mut(|d| d.insert_temp(egui::Id::new("graphon_alife_authoring_panel_v1"), PanelState{open:true,preview:true,selected:Some(123),..Default::default()}));
        let mut saw_validation = false;
        let mut saw_trace = false;
        for _ in 0..3 {
            let mut frame = ctx.run_ui(egui::RawInput {screen_rect:Some(egui::Rect::from_min_size(egui::Pos2::ZERO,egui::vec2(1600.,1200.))),..Default::default()}, |ui| {
                show(ui.ctx(), &mut world, &mut session);
            });
            let mut texts=Vec::new();
            for s in &frame.shapes {collect_text(&s.shape,&mut texts);}
            frame.textures_delta.clear();
            saw_validation |= texts.iter().any(|t|t.contains("unsupported scene authoring version"));
            saw_trace |= texts.iter().any(|t|t=="Trace");
            assert!(texts.iter().all(|t|!t.contains("First use of")&&!t.contains("Second use of")&&!t.contains("ID clashes")), "egui ID collision: {texts:?}");
        }
        assert!(saw_validation && saw_trace, "validation and trace must be rendered during test");
    }
}
