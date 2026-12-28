//! Opt-in A-Life authoring/diagnostics panel. All edits affect .ges
//! authoring data, not a Play-owned LivingWorld. Local undo is bounded.
use super::*;
use graphon_alife::{
    AgentId, AssetCatalog, AssetUid, PopulationRule, PortalId, QuestConstraint, RegionId,
    SceneAlifeAuthoring, SceneAlifeComponent, SceneAlifeNode, SmartObjectId, SmartTerrain,
    SpawnerId, TerrainId,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Default)]
struct PanelState {
    open: bool,
    selected: Option<u64>,
    undo: Vec<SceneAlifeAuthoring>,
    redo: Vec<SceneAlifeAuthoring>,
    preview: bool,
    draft_goal: String,
    draft_region: String,
    draft_agent: String,
    debug_agent: String,
    project: std::path::PathBuf,
    scene: String,
    feedback: Option<String>,
    overview: Option<std::sync::Arc<crate::world::alife::SimulationLodOverview>>,
    overview_at: f64,
}
impl PanelState {
    fn push_undo(&mut self, old: SceneAlifeAuthoring) {
        if self.undo.len() >= 64 {
            self.undo.remove(0);
        }
        self.undo.push(old);
        self.redo.clear();
    }
}
fn next_id() -> u64 {
    crate::asset_ids::new_uid().max(1)
}
fn uid(raw: u64) -> AssetUid {
    AssetUid::new(raw.max(1)).expect("nonzero")
}
fn region(raw: u64) -> RegionId {
    RegionId::new(raw.max(1)).expect("nonzero")
}
fn scene_node(component: SceneAlifeComponent) -> SceneAlifeNode {
    SceneAlifeNode {
        entity: next_id(),
        component,
        tags: BTreeSet::new(),
    }
}
fn label(component: &SceneAlifeComponent) -> String {
    match component {
        SceneAlifeComponent::Agent { agent, .. } => format!("Agent {}", agent.get()),
        SceneAlifeComponent::Region { region, .. } => format!("Region {}", region.get()),
        SceneAlifeComponent::Portal { portal, .. } => format!("Portal {}", portal.get()),
        SceneAlifeComponent::SmartTerrain { terrain, .. } => {
            format!("SmartTerrain {}", terrain.get())
        }
        SceneAlifeComponent::SmartObject { object, .. } => format!("SmartObject {}", object.get()),
        SceneAlifeComponent::PopulationSpawner { rule } => format!("Spawner {}", rule.id.get()),
        SceneAlifeComponent::QuestConstraint { quest, .. } => format!("Quest {}", quest.get()),
    }
}
fn add(ui: &mut egui::Ui, doc: &mut SceneAlifeAuthoring, state: &mut PanelState) {
    ui.menu_button("Создать", |ui| {
        let first = doc
            .components
            .iter()
            .find_map(|n| match n.component {
                SceneAlifeComponent::Region { region, .. } => Some(region),
                _ => None,
            })
            .unwrap_or_else(|| region(next_id()));
        if ui.button("AlifeRegion").clicked() {
            let id = region(next_id());
            doc.components.push(scene_node(SceneAlifeComponent::Region {
                region: id,
                scene: uid(next_id()),
            }));
            ui.close();
        }
        if ui.button("AlifeAgent").clicked() {
            doc.components.push(scene_node(SceneAlifeComponent::Agent {
                agent: AgentId::new(next_id()).unwrap(),
                archetype: uid(next_id()),
                region: first,
                position: [0.0; 3],
                max_health: 100.0,
                faction: None,
                squad: None,
            }));
            ui.close();
        }
        if ui.button("AlifePortal").clicked() {
            doc.components.push(scene_node(SceneAlifeComponent::Portal {
                portal: PortalId::new(next_id()).unwrap(),
                from: first,
                to: first,
                marker_in: [0.0; 3],
                marker_out: [0.0; 3],
            }));
            ui.close();
        }
        if ui.button("SmartTerrain").clicked() {
            let id = TerrainId::new(next_id()).unwrap();
            doc.components
                .push(scene_node(SceneAlifeComponent::SmartTerrain {
                    terrain: id,
                    region: first,
                    definition: SmartTerrain {
                        id,
                        region: first,
                        entrance: [0.0; 3],
                        exit: [0.0; 3],
                        jobs: Vec::new(),
                    },
                }));
            ui.close();
        }
        if ui.button("SmartObject").clicked() {
            doc.components
                .push(scene_node(SceneAlifeComponent::SmartObject {
                    object: SmartObjectId::new(next_id()).unwrap(),
                    region: first,
                    asset: uid(next_id()),
                    capacity: 1,
                }));
            ui.close();
        }
        if ui.button("PopulationSpawner").clicked() {
            doc.components
                .push(scene_node(SceneAlifeComponent::PopulationSpawner {
                    rule: PopulationRule {
                        id: SpawnerId::new(next_id()).unwrap(),
                        archetype: uid(next_id()),
                        faction: None,
                        region: first,
                        markers: vec![[0.0; 3]],
                        capacity: 8,
                        target: 4,
                        max_global: 100,
                        min_cooldown_ticks: 30,
                        max_health: 100.0,
                        resource: None,
                        max_age_ticks: 0,
                        migration_destinations: Vec::new(),
                        prey: None,
                        predator_pressure: 0.0,
                        active_window: None,
                        season_days: None,
                        calendar_season: None,
                    },
                }));
            ui.close();
        }
        if ui.button("QuestConstraint").clicked() {
            doc.components
                .push(scene_node(SceneAlifeComponent::QuestConstraint {
                    quest: uid(next_id()),
                    constraint: QuestConstraint::RequirePlayerCompletion,
                    owner: None,
                    priority: 100,
                    ttl_ticks: 600,
                    soft: false,
                }));
            ui.close();
        }
        if let Some(last) = doc.components.last() {
            state.selected = Some(last.entity)
        }
    });
}
fn edit_uint(ui: &mut egui::Ui, name: &str, id: &mut u64) -> bool {
    ui.horizontal(|ui| {
        ui.label(name);
        ui.add(egui::DragValue::new(id).range(1..=u64::MAX).speed(1.0))
            .changed()
    })
    .inner
}
fn edit_vec3(ui: &mut egui::Ui, name: &str, p: &mut [f32; 3]) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(name);
        for coord in p {
            changed |= ui.add(egui::DragValue::new(coord).speed(0.1)).changed();
        }
    });
    changed
}
fn inspector(ui: &mut egui::Ui, doc: &mut SceneAlifeAuthoring, selected: Option<u64>) {
    let Some(node) = doc
        .components
        .iter_mut()
        .find(|n| Some(n.entity) == selected)
    else {
        return;
    };
    ui.separator();
    ui.strong(label(&node.component));
    ui.label(format!("Scene entity: {}", node.entity));
    match &mut node.component {
        SceneAlifeComponent::Agent {
            agent,
            archetype,
            region,
            position,
            max_health,
            faction,
            squad,
        } => {
            let mut id = agent.get();
            if edit_uint(ui, "AgentId", &mut id) {
                if let Ok(v) = AgentId::new(id) {
                    *agent = v;
                }
            }
            let mut id = archetype.get();
            if edit_uint(ui, "Archetype UID", &mut id) {
                *archetype = uid(id);
            }
            let mut id = region.get();
            if edit_uint(ui, "RegionId", &mut id) {
                *region = region_id(id);
            }
            edit_vec3(ui, "Position", position);
            ui.add(
                egui::DragValue::new(max_health)
                    .range(1.0..=100_000.0)
                    .prefix("Max Health "),
            );
            ui.label(format!("Faction: {:?}, Squad: {:?}", faction, squad));
        }
        SceneAlifeComponent::Region { region, scene } => {
            let mut id = region.get();
            if edit_uint(ui, "RegionId", &mut id) {
                *region = region_id(id);
            }
            let mut id = scene.get();
            if edit_uint(ui, "Scene asset UID", &mut id) {
                *scene = uid(id);
            }
        }
        SceneAlifeComponent::Portal {
            portal,
            from,
            to,
            marker_in,
            marker_out,
        } => {
            let mut id = portal.get();
            if edit_uint(ui, "PortalId", &mut id) {
                *portal = PortalId::new(id).unwrap();
            }
            let mut id = from.get();
            if edit_uint(ui, "From region", &mut id) {
                *from = region_id(id);
            }
            let mut id = to.get();
            if edit_uint(ui, "To region", &mut id) {
                *to = region_id(id);
            }
            edit_vec3(ui, "Entry", marker_in);
            edit_vec3(ui, "Exit", marker_out);
        }
        SceneAlifeComponent::SmartTerrain {
            terrain,
            region,
            definition,
        } => {
            let mut id = terrain.get();
            if edit_uint(ui, "TerrainId", &mut id) {
                *terrain = TerrainId::new(id).unwrap();
                definition.id = *terrain;
            }
            let mut id = region.get();
            if edit_uint(ui, "RegionId", &mut id) {
                *region = region_id(id);
                definition.region = *region;
            }
            edit_vec3(ui, "Entrance", &mut definition.entrance);
            edit_vec3(ui, "Exit", &mut definition.exit);
            ui.label(format!(
                "Jobs: {} (configure in SmartTerrain asset)",
                definition.jobs.len()
            ));
        }
        SceneAlifeComponent::SmartObject {
            object,
            region,
            asset,
            capacity,
        } => {
            let mut id = object.get();
            if edit_uint(ui, "ObjectId", &mut id) {
                *object = SmartObjectId::new(id).unwrap();
            }
            let mut id = region.get();
            if edit_uint(ui, "RegionId", &mut id) {
                *region = region_id(id);
            }
            let mut id = asset.get();
            if edit_uint(ui, "Asset UID", &mut id) {
                *asset = uid(id);
            }
            ui.add(egui::DragValue::new(capacity).range(1..=65535).speed(1.0));
        }
        SceneAlifeComponent::PopulationSpawner { rule } => {
            let mut id = rule.region.get();
            if edit_uint(ui, "RegionId", &mut id) {
                rule.region = region_id(id);
            }
            let mut id = rule.archetype.get();
            if edit_uint(ui, "Archetype UID", &mut id) {
                rule.archetype = uid(id);
            }
            ui.horizontal_wrapped(|ui| {
                ui.label("Capacity");
                ui.add(egui::DragValue::new(&mut rule.capacity).range(1..=100000));
                ui.label("Target");
                ui.add(egui::DragValue::new(&mut rule.target).range(0..=rule.capacity));
            });
            for (index, marker) in rule.markers.iter_mut().enumerate() {
                ui.push_id(("alife_spawn_marker", index), |ui| {
                    edit_vec3(ui, "Spawn", marker)
                });
            }
            if ui.button("Add marker").clicked() {
                rule.markers.push([0.0; 3]);
            }
        }
        SceneAlifeComponent::QuestConstraint {
            quest,
            constraint,
            owner,
            priority,
            ttl_ticks,
            soft,
        } => {
            let mut id = quest.get();
            if edit_uint(ui, "Quest UID", &mut id) {
                *quest = uid(id);
            }
            let mut raw = owner.map_or(0, |id| id.get());
            if edit_uint(ui, "Owner AgentId", &mut raw) {
                *owner = AgentId::new(raw).ok();
            }
            ui.add(egui::DragValue::new(priority).prefix("Priority "));
            ui.add(
                egui::DragValue::new(ttl_ticks)
                    .range(1..=u64::MAX)
                    .prefix("TTL ticks "),
            );
            ui.checkbox(soft, "Soft constraint");
            ui.label(format!("Constraint: {constraint:?}"));
        }
    }
    let mut tags = node.tags.iter().cloned().collect::<Vec<_>>().join(", ");
    ui.horizontal(|ui| {
        ui.label("Tags");
        if ui.text_edit_singleline(&mut tags).changed() {
            node.tags = tags
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
        }
    });
}
fn region_id(raw: u64) -> RegionId {
    RegionId::new(raw.max(1)).unwrap()
}

fn panel_id() -> egui::Id {
    egui::Id::new("graphon_alife_authoring_panel_v1")
}
pub(crate) fn is_open(ctx: &egui::Context) -> bool {
    ctx.data_mut(|d| d.get_temp::<PanelState>(panel_id()).is_some_and(|s| s.open))
}
pub(crate) fn toggle(ctx: &egui::Context) {
    ctx.data_mut(|d| {
        let mut state = d.get_temp::<PanelState>(panel_id()).unwrap_or_default();
        state.open = !state.open;
        d.insert_temp(panel_id(), state);
    });
}
pub(crate) fn show(ctx: &egui::Context, world: &mut World, _session: &mut EditorSession) {
    if !world.project.alife.is_enabled() {
        return;
    }
    let id = panel_id();
    let mut state: PanelState = ctx.data_mut(|data| data.get_temp(id)).unwrap_or_default();
    if state.project != world.project_path || state.scene != world.scene_path {
        state = PanelState {
            open: state.open,
            preview: state.preview,
            project: world.project_path.clone(),
            scene: world.scene_path.clone(),
            ..Default::default()
        };
    }
    if !ctx.egui_wants_keyboard_input()
        && ctx.input_mut(|i| {
            i.consume_key(egui::Modifiers::CTRL | egui::Modifiers::SHIFT, egui::Key::A)
        })
    {
        state.open = !state.open;
    }
    if !state.open {
        ctx.data_mut(|data| data.insert_temp(id, state));
        return;
    }
    let now = ctx.input(|i| i.time);
    if !world.playing {
        state.overview = None;
    } else if state.overview.is_none() || now - state.overview_at >= 0.25 {
        state.overview = world.simulation_lod_overview().map(std::sync::Arc::new);
        state.overview_at = now;
    }
    let mut open = state.open;
    let mut debug_pause = None;
    let mut debug_step = false;
    let mut debug_select = None;
    let mut debug_pin = None;
    let mut debug_capture = None;
    egui::Window::new("Simulation LOD — Редактор и отладчик")
        .id(egui::Id::new("graphon_alife_panel_window"))
        .open(&mut open)
        .default_size(egui::vec2(460.0, 530.0))
        .min_width(330.0)
        .resizable(true)
        .vscroll(true)
        .show(ctx, |ui| {
            let mut draft = world.alife_authoring.clone().unwrap_or_else(|| {
                let rel = world
                    .scene_path
                    .strip_prefix("assets/")
                    .unwrap_or(&world.scene_path);
                SceneAlifeAuthoring::new(uid(world.assets.uid_of(rel).unwrap_or_else(next_id)))
            });
            let current = &mut draft;
            let before = current.clone();
            let mut history_action = false;
            if world.playing {
                ui.label("Play: авторинг только для чтения. Остановите Play для редактирования.");
            }
            ui.horizontal_wrapped(|ui| {
                ui.add_enabled_ui(!world.playing, |ui| add(ui, current, &mut state));
                if ui
                    .add_enabled(
                        !world.playing && !state.undo.is_empty(),
                        egui::Button::new("Отменить"),
                    )
                    .clicked()
                {
                    if let Some(previous) = state.undo.pop() {
                        state.redo.push(current.clone());
                        *current = previous;
                        history_action = true;
                    }
                }
                if ui
                    .add_enabled(
                        !world.playing && !state.redo.is_empty(),
                        egui::Button::new("Повторить"),
                    )
                    .clicked()
                {
                    if let Some(next) = state.redo.pop() {
                        state.undo.push(current.clone());
                        *current = next;
                        history_action = true;
                    }
                }
                ui.checkbox(&mut state.preview, "Диагностика");
            });
            ui.horizontal_wrapped(|ui| {
                let mut labels = super::alife_nameplates::enabled(ctx);
                if ui.checkbox(&mut labels, "Подписи НПС").changed() {
                    super::alife_nameplates::set_enabled(ctx, labels);
                }
            });
            ui.separator();
            let selection = state.selected;
            egui::ScrollArea::vertical()
                .id_salt("alife_authoring_components")
                .max_height(155.0)
                .show(ui, |ui| {
                    for node in &current.components {
                        let selected = selection == Some(node.entity);
                        if ui
                            .selectable_label(
                                selected,
                                format!("{} · {}", node.entity, label(&node.component)),
                            )
                            .clicked()
                        {
                            state.selected = Some(node.entity);
                        }
                    }
                });
            let mut remove = false;
            if ui
                .add_enabled(
                    !world.playing && state.selected.is_some(),
                    egui::Button::new("Удалить компонент"),
                )
                .clicked()
            {
                remove = true;
            }
            if remove {
                current
                    .components
                    .retain(|n| Some(n.entity) != state.selected);
                state.selected = None;
            }
            ui.add_enabled_ui(!world.playing, |ui| {
                ui.push_id(("alife_component_inspector", state.selected), |ui| {
                    inspector(ui, current, state.selected)
                });
            });
            if state.preview {
                ui.separator();
                ui.strong("Validation — read only");
                let mut catalog = AssetCatalog::default();
                for node in &current.components {
                    catalog.tag_dictionary.extend(node.tags.iter().cloned());
                }
                for reference in &current.assets {
                    if world.assets.path_of(reference.id.get()).is_some() {
                        catalog.known.insert(reference.id, reference.kind);
                    }
                }
                let diagnostics = current.validate(&catalog, None);
                if diagnostics.issues.is_empty() {
                    ui.label("No authoring issues found");
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt("alife_authoring_validation")
                        .max_height(110.0)
                        .show(ui, |ui| {
                            for issue in diagnostics.issues.iter().take(64) {
                                ui.colored_label(
                                    egui::Color32::YELLOW,
                                    format!("{:?}: {}", issue.kind, issue.detail),
                                );
                            }
                        });
                }
                if let Some(session) = world.simulation_session.as_ref() {
                    let snapshot = session.living.debugger.snapshot(&session.living, None, 128);
                    ui.separator();
                    ui.strong("Отладчик симуляции");
                    if let Some(overview) = &state.overview {
                        super::simulation_lod_ui::overview(ui, overview);
                    }
                    let mut capture = session.living.debugger.enabled();
                    if ui
                        .checkbox(&mut capture, "Запись журнала")
                        .on_hover_text(
                            "Сбор трассировки и замеров требует дополнительных ресурсов.",
                        )
                        .changed()
                    {
                        debug_capture = Some(capture);
                    }
                    ui.horizontal_wrapped(|ui| {
                        let paused = session.living.debugger.paused_by_debugger();
                        if ui
                            .button(if paused {
                                "Продолжить"
                            } else {
                                "Пауза"
                            })
                            .clicked()
                        {
                            debug_pause = Some(!paused);
                        }
                        if ui.button("Шаг").clicked() {
                            debug_step = true;
                        }
                        let region = session
                            .living
                            .debugger
                            .selected()
                            .and_then(|id| session.living.runtime().registry().get(id))
                            .map(|r| r.region);
                        let pinned = region.is_some_and(|r| {
                            session
                                .living
                                .system
                                .residency
                                .has_pin(r, graphon_alife::Pin::DebugObserver)
                        });
                        if ui
                            .add_enabled(
                                region.is_some(),
                                egui::Button::new(if pinned {
                                    "Открепить регион"
                                } else {
                                    "Закрепить регион"
                                }),
                            )
                            .on_disabled_hover_text("Сначала выберите НПС")
                            .clicked()
                        {
                            if let Some(id) = session.living.debugger.selected() {
                                if let Some(record) = session.living.runtime().registry().get(id) {
                                    debug_pin = Some((record.region, !pinned));
                                }
                            }
                        }
                    });
                    // The pinned region can outlive the selected agent's stay.
                    // Expose every debug pin so it is always possible to release it.
                    for diagnostic in session.living.system.residency.diagnostics().regions {
                        if !diagnostic.pins.contains(&graphon_alife::Pin::DebugObserver) {
                            continue;
                        }
                        ui.push_id(("alife_debug_pin", diagnostic.region.get()), |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(format!("Закреплён регион №{}", diagnostic.region.get()));
                                if ui.button("Открепить").clicked() {
                                    debug_pin = Some((diagnostic.region, false));
                                }
                            });
                        });
                    }
                    ui.label(format!(
                        "Seed: {}, tick: {}, agents: {}, online: {}, due jobs: {}",
                        session.living.runtime().config().seed(),
                        snapshot.tick.get(),
                        snapshot.total_agents,
                        snapshot.active_agents,
                        snapshot.jobs_due
                    ));
                    ui.horizontal_wrapped(|ui| {
                        ui.label("AgentId");
                        ui.text_edit_singleline(&mut state.debug_agent);
                        if ui.button("Выбрать").clicked() {
                            debug_select = state
                                .debug_agent
                                .parse::<u64>()
                                .ok()
                                .and_then(|id| AgentId::new(id).ok());
                            if debug_select.is_none() {
                                state.feedback = Some("Введите ненулевой числовой AgentId".into());
                            }
                        }
                    });
                    let selected = session.living.debugger.selected();
                    let selected_snapshot = selected
                        .and_then(|id| session.living.debugger.agent_snapshot(&session.living, id));
                    let rows = if selected.is_some() {
                        selected_snapshot.as_slice()
                    } else {
                        snapshot.agents.as_slice()
                    };
                    for agent in rows.iter().take(15) {
                        ui.label(format!(
                            "{} · {:?} · region {} · health {:.1} · goal {:?}",
                            agent.id.get(),
                            agent.lod,
                            agent.region.get(),
                            agent.health,
                            agent.goal
                        ));
                        if selected == Some(agent.id) {
                            super::simulation_lod_ui::entity_channels(
                                ui,
                                &world.simulation_entity_channels(agent.id),
                            );
                            ui.label(format!(
                                "Action {:?}, task {:?}, claim {:?}, threat {:.2}",
                                agent.action, agent.task, agent.claim, agent.threat
                            ));
                            for score in agent.utility.iter().take(12) {
                                ui.label(format!(
                                    "Utility {:?} {:.3} blocked={}",
                                    score.goal, score.score, score.blocked
                                ));
                            }
                            for fact in agent.knowledge.iter().take(8) {
                                ui.label(format!(
                                    "Known {:?} confidence {:.2}",
                                    fact.target, fact.confidence
                                ));
                            }
                        }
                    }
                    ui.separator();
                    ui.strong("Latency (µs)");
                    for stage in [
                        graphon_alife::DebugStage::Scheduler,
                        graphon_alife::DebugStage::Navigation,
                        graphon_alife::DebugStage::Cognition,
                        graphon_alife::DebugStage::Events,
                        graphon_alife::DebugStage::LOD,
                    ] {
                        if let Some(m) = session.living.debugger.quantiles(stage) {
                            ui.label(format!(
                                "{stage:?}: p50={} p95={} p99={} n={}",
                                m.p50_micros, m.p95_micros, m.p99_micros, m.count
                            ));
                        }
                    }
                    ui.separator();
                    ui.strong("Журнал");
                    egui::ScrollArea::vertical()
                        .id_salt("alife_simulation_trace")
                        .max_height(90.0)
                        .show(ui, |ui| {
                            for entry in session.living.debugger.trace().rev().take(30) {
                                ui.small(format!(
                                    "{} {:?} {} {}",
                                    entry.tick.get(),
                                    entry.stage,
                                    entry.code,
                                    entry.details
                                ));
                            }
                        });
                    ui.separator();
                    ui.label(format!(
                        "Markets: {}, territories: {}, events: {}",
                        snapshot.markets.len(),
                        snapshot.territories.len(),
                        snapshot.event_history.len()
                    ));
                }
            }
            if !world.playing && *current != before {
                if !history_action {
                    state.push_undo(before);
                }
                world.alife_authoring = Some(draft);
            }
            ui.separator();
            if let Some(message) = &state.feedback {
                ui.colored_label(egui::Color32::YELLOW, message);
            }
            ui.small(
                "Авторинг A-Life хранится в .ges, постоянное состояние симуляции — в .gesave.",
            );
        });
    if let Some(enabled) = debug_capture {
        state.feedback = world.alife_debug_enable(enabled).err();
    }
    if let Some(paused) = debug_pause {
        state.feedback = world.alife_debug_pause(paused).err();
    }
    if debug_step {
        state.feedback = world.alife_debug_step().err();
    }
    if let Some(agent) = debug_select {
        state.feedback = world.alife_debug_select(Some(agent)).err();
    }
    if let Some((region, enabled)) = debug_pin {
        state.feedback = world.alife_debug_pin_region(region, enabled).err();
    }
    state.open = open;
    ctx.data_mut(|data| data.insert_temp(id, state));
}

#[cfg(test)]
mod tests {
    use super::*;
    fn collect_text(shape: &egui::Shape, texts: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(t) => texts.push(t.galley.job.text.clone()),
            egui::Shape::Vec(shapes) => {
                for s in shapes {
                    collect_text(s, texts);
                }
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
        )
        .unwrap();
        world.alife_authoring = None;
        world.playing = true;
        let def: crate::world::alife::AlifeWorldDefinition = serde_yaml_ng::from_str(
            "primary: 1\nregions: [{id: 1, scene: 1}]\nportals: []\nagents: []\n",
        )
        .unwrap();
        world.alife_start_definition(def).unwrap();
        let mut doc = SceneAlifeAuthoring::new(uid(1));
        doc.components.push(SceneAlifeNode {
            entity: 123,
            component: SceneAlifeComponent::Region {
                region: region(1),
                scene: uid(1),
            },
            tags: BTreeSet::new(),
        });
        // Exercise all three scroll areas: components, validation and trace.
        doc.version = 0;
        world.alife_authoring = Some(doc);
        let mut session = crate::editor::test_session();
        ctx.data_mut(|d| {
            d.insert_temp(
                egui::Id::new("graphon_alife_authoring_panel_v1"),
                PanelState {
                    open: true,
                    preview: true,
                    selected: Some(123),
                    project: world.project_path.clone(),
                    scene: world.scene_path.clone(),
                    ..Default::default()
                },
            )
        });
        let mut saw_validation = false;
        let mut saw_trace = false;
        let mut saw_footer = false;
        let mut scroll_pos = None;
        for frame_index in 0..18 {
            let events = if frame_index == 4 {
                vec![
                    egui::Event::PointerMoved(scroll_pos.expect("diagnostics checkbox visible")),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0., -1000.),
                        modifiers: egui::Modifiers::NONE,
                        phase: egui::TouchPhase::Move,
                    },
                ]
            } else {
                Vec::new()
            };
            let mut frame = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1600., 1200.),
                    )),
                    time: Some(frame_index as f64 / 60.),
                    events,
                    ..Default::default()
                },
                |ui| show(ui.ctx(), &mut world, &mut session),
            );
            let mut texts = Vec::new();
            for s in &frame.shapes {
                collect_text(&s.shape, &mut texts);
                if let egui::Shape::Text(t) = &s.shape {
                    if t.galley.job.text == "Диагностика" {
                        scroll_pos = Some(t.pos + t.galley.size() * 0.5);
                    }
                }
            }
            frame.textures_delta.clear();
            saw_validation |= texts
                .iter()
                .any(|t| t.contains("unsupported scene authoring version"));
            saw_trace |= texts.iter().any(|t| t == "Журнал");
            saw_footer |= texts.iter().any(|t| t.contains("Авторинг A-Life хранится"));
            assert!(
                texts.iter().all(|t| !t.contains("First use of")
                    && !t.contains("Second use of")
                    && !t.contains("ID clashes")),
                "egui ID collision: {texts:?}"
            );
        }
        assert!(
            saw_validation && saw_trace && saw_footer,
            "validation, trace and footer must be reachable"
        );
    }

    #[test]
    fn alife_panel_open_is_read_only_without_authored_data() {
        for size in [egui::vec2(1280., 720.), egui::vec2(3840., 2160.)] {
            let ctx = egui::Context::default();
            let mut world = World::from_scene(&crate::scene::SceneData::demo());
            world.project = crate::project::ProjectSettings::from_gproj_str(
                "name: A-Life UI Test\nalife:\n  enabled: true\n",
            )
            .unwrap();
            world.alife_authoring = None;
            let mut session = crate::editor::test_session();
            toggle(&ctx);
            let mut texts = Vec::new();
            for _ in 0..4 {
                let mut frame = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                        ..Default::default()
                    },
                    |ui| show(ui.ctx(), &mut world, &mut session),
                );
                texts.clear();
                for s in &frame.shapes {
                    collect_text(&s.shape, &mut texts);
                }
                frame.textures_delta.clear();
            }
            assert!(
                world.alife_authoring.is_none(),
                "opening diagnostics must not dirty scene"
            );
            for needle in [
                "Создать",
                "Диагностика",
                "Подписи НПС",
                "Авторинг A-Life хранится",
            ] {
                assert!(
                    texts.iter().any(|t| t.contains(needle)),
                    "{size:?}: missing {needle}: {texts:?}"
                );
            }
            assert!(texts
                .iter()
                .all(|t| !t.contains("First use of") && !t.contains("Second use of")));
        }
    }
}
