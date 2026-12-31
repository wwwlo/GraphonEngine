//! Interactive read-only global navigation graph. All counts come from A-Life.
use super::alife_nameplates::{lod_label, travel_label};
use crate::world::{
    alife::{AlifeGraphPortal, AlifeGraphRegion, AlifeGraphSnapshot},
    World,
};
use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, Vec2};
use graphon_alife::{AgentId, PortalId, RegionId, ResidencyState};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};

#[derive(Clone, Default)]
struct GraphState {
    open: bool,
    region: Option<RegionId>,
    portal: Option<PortalId>,
    agent: Option<AgentId>,
    snapshot: Option<Arc<AlifeGraphSnapshot>>,
    error: Option<String>,
    last_refresh: f64,
    project: std::path::PathBuf,
    scene: String,
    zoom: f32,
    pan: Vec2,
    fit: bool,
    show_closed: bool,
    initialized: bool,
    was_live: bool,
    filter: String,
    spatial_sample: Option<crate::simulation_gpu::SpatialBandSample>,
    overview: Option<Arc<crate::world::alife::SimulationLodOverview>>,
    selected_channels: Vec<crate::world::alife::SimulationEntityChannel>,
}
fn id() -> egui::Id {
    egui::Id::new("alife_global_graph_v1")
}
pub(crate) fn is_open(ctx: &egui::Context) -> bool {
    ctx.data_mut(|d| d.get_temp::<GraphState>(id()).is_some_and(|s| s.open))
}
pub(crate) fn toggle(ctx: &egui::Context) {
    ctx.data_mut(|d| {
        let mut s = d.get_temp::<GraphState>(id()).unwrap_or_default();
        s.open = !s.open;
        s.snapshot = None;
        s.error = None;
        s.fit = true;
        d.insert_temp(id(), s);
    });
}
fn state_label(state: Option<ResidencyState>) -> &'static str {
    match state {
        Some(ResidencyState::Loaded) => "Загружен",
        Some(ResidencyState::Loading) => "Загрузка",
        Some(ResidencyState::Unloading) => "Выгрузка",
        Some(ResidencyState::Unloaded) => "Выгружен",
        None => "Проект",
    }
}
fn state_color(r: &AlifeGraphRegion) -> Color32 {
    match r.state {
        Some(ResidencyState::Loaded) => Color32::from_rgb(89, 196, 139),
        Some(ResidencyState::Loading | ResidencyState::Unloading) => {
            Color32::from_rgb(230, 177, 73)
        }
        Some(ResidencyState::Unloaded) => Color32::from_rgb(122, 137, 156),
        None => Color32::from_rgb(100, 166, 224),
    }
}
const NODE: Vec2 = Vec2::new(192., 98.);
const STEP: Vec2 = Vec2::new(280., 155.);
/// Deterministic breadth-first topology layout, including disconnected regions.
/// Undirected adjacency is used only for positioning; arrows preserve direction.
fn layout(s: &AlifeGraphSnapshot) -> BTreeMap<RegionId, Pos2> {
    let mut adjacent: BTreeMap<RegionId, Vec<RegionId>> =
        s.regions.iter().map(|r| (r.id, Vec::new())).collect();
    for e in &s.portals {
        if let Some(v) = adjacent.get_mut(&e.portal.from) {
            v.push(e.portal.to);
        }
        if let Some(v) = adjacent.get_mut(&e.portal.to) {
            v.push(e.portal.from);
        }
    }
    let mut depth = BTreeMap::new();
    let mut queue = VecDeque::new();
    let mut column = 0usize;
    for root in std::iter::once(s.primary).chain(s.regions.iter().map(|r| r.id)) {
        if depth.contains_key(&root) || !adjacent.contains_key(&root) {
            continue;
        }
        depth.insert(root, column);
        queue.push_back(root);
        let mut max_col = column;
        while let Some(node) = queue.pop_front() {
            let col = depth[&node];
            max_col = max_col.max(col);
            for &next in &adjacent[&node] {
                if adjacent.contains_key(&next) && !depth.contains_key(&next) {
                    depth.insert(next, col + 1);
                    queue.push_back(next);
                }
            }
        }
        column = max_col + 1;
    }
    let mut rows: BTreeMap<usize, usize> = BTreeMap::new();
    depth
        .into_iter()
        .map(|(r, c)| {
            let row = rows.entry(c).or_default();
            let p = Pos2::new(c as f32 * STEP.x, *row as f32 * STEP.y);
            *row += 1;
            (r, p)
        })
        .collect()
}
fn portal_color(e: &AlifeGraphPortal, highlight: bool) -> Color32 {
    if highlight {
        Color32::from_rgb(99, 201, 255)
    } else if !e.portal.open {
        Color32::from_rgb(220, 91, 91)
    } else if e.waiting > 0 {
        Color32::from_rgb(240, 185, 69)
    } else if e.moving > 0 {
        Color32::from_rgb(94, 205, 151)
    } else {
        Color32::from_rgb(120, 144, 167)
    }
}
fn canvas(
    ui: &mut egui::Ui,
    s: &AlifeGraphSnapshot,
    state: &mut GraphState,
    routing: crate::editor_settings::WireRoutingStyle,
) {
    let positions = layout(s);
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(
            ui.available_width().max(200.),
            (ui.ctx().content_rect().height() * 0.32).clamp(180., 420.),
        ),
        Sense::click_and_drag(),
    );
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 5., Color32::from_rgb(19, 24, 32));
    if positions.is_empty() {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "Нет регионов",
            FontId::proportional(14.),
            Color32::GRAY,
        );
        return;
    }
    let content = positions.values().fold(Rect::NOTHING, |r, p| {
        r.union(Rect::from_center_size(*p, NODE))
    });
    if state.fit || state.zoom <= 0. {
        state.zoom = ((rect.width() - 36.) / content.width().max(1.))
            .min((rect.height() - 36.) / content.height().max(1.))
            .clamp(0.08, 1.4);
        state.pan = -(content.center().to_vec2() * state.zoom);
        state.fit = false;
    }
    if response.dragged() {
        state.pan += response.drag_delta();
    }
    if response.hovered() {
        let scroll = ui.input_mut(|i| std::mem::take(&mut i.smooth_scroll_delta.y));
        if scroll != 0. {
            let pointer = ui.input(|i| i.pointer.hover_pos()).unwrap_or(rect.center());
            let old = state.zoom;
            state.zoom = (old * (scroll * 0.002).exp()).clamp(0.04, 3.);
            let rel = pointer - rect.center();
            state.pan = rel - (rel - state.pan) * (state.zoom / old);
        }
    }
    let zoom = state.zoom;
    let screen = |p: Pos2| rect.center() + state.pan + p.to_vec2() * zoom;
    let nodes: BTreeMap<_, _> = positions
        .iter()
        .map(|(r, p)| (*r, Rect::from_center_size(screen(*p), NODE * zoom)))
        .collect();
    let highlighted = s
        .agents
        .iter()
        .find(|a| Some(a.id) == state.agent)
        .map(|a| a.remaining.as_slice())
        .unwrap_or(&[]);
    let mut groups: BTreeMap<(RegionId, RegionId), Vec<&AlifeGraphPortal>> = BTreeMap::new();
    for e in &s.portals {
        if state.show_closed || e.portal.open {
            let p = &e.portal;
            let key = (p.from.min(p.to), p.from.max(p.to));
            groups.entry(key).or_default().push(e);
        }
    }
    let pointer = ui
        .input(|i| i.pointer.hover_pos())
        .filter(|p| rect.contains(*p));
    let mut links = Vec::new();
    let mut portals = Vec::new();
    for ((lo, hi), edges) in groups {
        let (Some(a), Some(b)) = (nodes.get(&lo), nodes.get(&hi)) else {
            continue;
        };
        for (i, &e) in edges.iter().enumerate() {
            let (from, to) = if e.portal.from == lo { (a, b) } else { (b, a) };
            links.push(crate::directed_graph_wire::DirectedLink {
                source: e.portal.from.get() as u64,
                from: *from,
                to: *to,
                lane: i,
                count: edges.len(),
            });
            portals.push(e);
        }
    }
    let blockers: Vec<_> = nodes.values().copied().collect();
    let routes = crate::directed_graph_wire::DirectedWire::for_canvas(
        ui,
        "region_wire_routes",
        routing.snarl_style(),
        &links,
        &blockers,
        zoom,
    );
    use crate::directed_graph_wire::{DirectedWire, WireHit};
    let hovered_edge = pointer
        .map(|p| DirectedWire::pick(&routes, p, 10.))
        .unwrap_or(WireHit::Miss);
    for (&e, route) in portals.iter().zip(routes.iter()) {
        let selected = state.portal == Some(e.portal.id) || highlighted.contains(&e.portal.id);
        let tint = portal_color(e, selected);
        let stroke = Stroke::new(if selected { 3. } else { 1.6 }, tint);
        let mid = route.midpoint();
        route.paint(&painter, stroke, 8. * zoom.clamp(0.6, 1.4));
        if zoom > 0.38 {
            let text = format!("№{} · {} / {}", e.portal.id.get(), e.moving, e.waiting);
            let galley = painter.layout_no_wrap(
                text,
                FontId::proportional((11. * zoom).clamp(8., 16.)),
                tint,
            );
            painter.rect_filled(
                Rect::from_center_size(mid, galley.size() + Vec2::splat(5.)),
                3.,
                Color32::from_rgb(19, 24, 32),
            );
            painter.galley(mid - galley.size() * 0.5, galley, tint);
        }
    }
    let mut hovered_node = None;
    for r in &s.regions {
        let Some(&node) = nodes.get(&r.id) else {
            continue;
        };
        if !node.intersects(rect) {
            continue;
        }
        let active = state.region == Some(r.id);
        let tint = state_color(r);
        painter.rect_filled(node, 5., Color32::from_rgb(34, 43, 54));
        painter.rect_stroke(
            node,
            5.,
            Stroke::new(
                if active { 3. } else { 1.5 },
                if active { Color32::WHITE } else { tint },
            ),
            egui::StrokeKind::Inside,
        );
        let scale = zoom.clamp(0.25, 2.);
        let mut np = painter.clone();
        np.set_clip_rect(node.intersect(painter.clip_rect()));
        let title = format!(
            "{} · №{}",
            crate::sg_blackboard::clip_middle(&r.name, 18),
            r.id.get()
        );
        np.text(
            node.center_top() + Vec2::new(0., 14. * zoom),
            Align2::CENTER_CENTER,
            title,
            FontId::proportional(15. * scale),
            Color32::WHITE,
        );
        if zoom > 0.36 {
            np.text(
                node.center_top() + Vec2::new(0., 36. * zoom),
                Align2::CENTER_CENTER,
                state_label(r.state),
                FontId::proportional(12. * scale),
                tint,
            );
            let status = if s.live {
                format!("НПС {} · в мире {}", r.total, r.online)
            } else {
                format!("Стартовых НПС: {}", r.total)
            };
            np.text(
                node.center_top() + Vec2::new(0., 56. * zoom),
                Align2::CENTER_CENTER,
                status,
                FontId::proportional(12. * scale),
                Color32::LIGHT_GRAY,
            );
            let mark = if s.player_region == Some(r.id) {
                "Регион игрока".into()
            } else if s.primary == r.id {
                "Главный регион".into()
            } else if s.live {
                format!("Угроза {:.2}", r.threat)
            } else {
                String::new()
            };
            np.text(
                node.center_top() + Vec2::new(0., 79. * zoom),
                Align2::CENTER_CENTER,
                mark,
                FontId::proportional(11. * scale),
                Color32::LIGHT_GRAY,
            );
        }
        if pointer.is_some_and(|p| node.contains(p)) {
            hovered_node = Some(r.id);
            if response.hovered() {
                response
                    .clone()
                    .on_hover_text(format!("{} · №{}", r.name, r.id.get()));
            }
        }
    }
    if response.clicked() {
        if let Some(r) = hovered_node {
            state.region = Some(r);
            state.portal = None;
            state.agent = None;
            state.last_refresh = -100.;
        } else if let WireHit::Unique(i) = hovered_edge {
            state.portal = portals.get(i).map(|p| p.portal.id);
        } else if hovered_edge == WireHit::Miss {
            state.region = None;
            state.portal = None;
            state.agent = None;
            state.last_refresh = -100.;
        }
    }
    painter.text(
        rect.left_bottom() + Vec2::new(9., -7.),
        Align2::LEFT_BOTTOM,
        "Колесо — масштаб · перетаскивание — обзор · щелчок — выбор",
        FontId::proportional(11.),
        Color32::GRAY,
    );
}
fn region_name(s: &AlifeGraphSnapshot, id: RegionId) -> String {
    s.regions
        .iter()
        .find(|r| r.id == id)
        .map(|r| r.name.clone())
        .unwrap_or_else(|| format!("Регион №{}", id.get()))
}
fn details(ui: &mut egui::Ui, s: &AlifeGraphSnapshot, state: &mut GraphState) {
    ui.horizontal_wrapped(|ui| {
        if ui
            .selectable_label(state.region.is_none(), "Все регионы")
            .clicked()
        {
            state.region = None;
            state.portal = None;
            state.agent = None;
            state.last_refresh = -100.;
        }
        let selected_name = state
            .region
            .map(|r| region_name(s, r))
            .unwrap_or_else(|| "Все регионы".into());
        egui::ComboBox::from_id_salt("alife_graph_region")
            .width(180.)
            .truncate()
            .selected_text(crate::sg_blackboard::clip_middle(&selected_name, 26))
            .show_ui(ui, |ui| {
                if ui
                    .selectable_value(&mut state.region, None, "Все регионы")
                    .changed()
                {
                    state.agent = None;
                    state.last_refresh = -100.;
                }
                for r in &s.regions {
                    if ui
                        .selectable_value(
                            &mut state.region,
                            Some(r.id),
                            crate::sg_blackboard::clip_middle(&r.name, 52),
                        )
                        .on_hover_text(&r.name)
                        .changed()
                    {
                        state.agent = None;
                        state.last_refresh = -100.;
                    }
                }
            });
        if let Some(r) = s.regions.iter().find(|r| Some(r.id) == state.region) {
            ui.label(format!(
                "{} · сцена №{} · владелец: {} · угроза {:.2}",
                state_label(r.state),
                r.scene.get(),
                crate::sg_blackboard::clip_middle(&r.owner, 32),
                r.threat
            ));
            if let Some([x, z]) = r.center {
                ui.label(format!("X {:.1}, Z {:.1}", x, z));
            }
        }
    });
    if let Some(e) = s.portals.iter().find(|e| Some(e.portal.id) == state.portal) {
        let p = &e.portal;
        ui.label(format!("Портал №{}: {} → {} | {} | {} тактов | опасность {} | лимит переходов/такт {} | в пути {} | ожидание {}",
            p.id.get(),region_name(s,p.from),region_name(s,p.to),if p.open{"открыт"}else{"закрыт"},p.travel_ticks,p.danger_cost,
            e.capacity.map_or_else(||"без ограничения".into(),|c|c.to_string()),e.moving,e.waiting));
        ui.label(format!("Выход {:?} → вход {:?}", p.exit, p.entry));
    }
    if !s.live {
        ui.label("Предпросмотр конфигурации проекта и текущей сцены. Запустите Play для наблюдения за симуляцией.");
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(format!("НПС: {} из {}", s.agents.len(), s.selected_total));
        ui.label("Поиск по списку:");
        ui.add(egui::TextEdit::singleline(&mut state.filter).desired_width(160.));
        if ui.button("Сброс").clicked() {
            state.filter.clear();
            state.agent = None;
        }
    });
    if s.agents.len() < s.selected_total {
        ui.weak("Показаны первые 256 НПС. Выберите регион для уточнения списка; поиск действует по показанным строкам.");
    }
    let filter = state.filter.trim().to_lowercase();
    egui::ScrollArea::vertical()
        .id_salt("alife_graph_agent_rows")
        .max_height(220.)
        .show(ui, |ui| {
            let mut shown = 0;
            for a in &s.agents {
                let text = format!(
                    "№{} · {} · {} · {} · здоровье {:.0} · {}",
                    a.id.get(),
                    region_name(s, a.region),
                    a.faction,
                    lod_label(a.lod),
                    a.health,
                    a.names.goal
                );
                if !filter.is_empty()
                    && !text.to_lowercase().contains(&filter)
                    && !a.names.action.to_lowercase().contains(&filter)
                    && !a.names.task.to_lowercase().contains(&filter)
                {
                    continue;
                }
                shown += 1;
                ui.push_id(a.id.get(), |ui| {
                    let response = ui
                        .add_sized(
                            [ui.available_width(), ui.spacing().interact_size.y],
                            egui::Button::selectable(state.agent == Some(a.id), &text).truncate(),
                        )
                        .on_hover_text(text);
                    if response.clicked() {
                        state.agent = Some(a.id);
                    }
                });
            }
            if shown == 0 {
                ui.weak("НПС не найдены. Измените фильтр или выберите другой регион.");
            }
        });
    if let Some(a) = s.agents.iter().find(|a| Some(a.id) == state.agent) {
        ui.separator();
        ui.label(format!(
            "НПС №{} · {}",
            a.id.get(),
            if a.online {
                "материализован"
            } else {
                "логическая симуляция"
            }
        ));
        ui.label(format!(
            "Цель: {} | Действие: {} | Задача: {}",
            a.names.goal, a.names.action, a.names.task
        ));
        if let Some(d) = a.destination {
            ui.label(format!(
                "Назначение: {} · {} · прогресс текущего портала {:.0}%",
                region_name(s, d),
                a.status.map(travel_label).unwrap_or("—"),
                a.progress * 100.
            ));
            ui.label(format!(
                "Оставшиеся порталы: {}",
                a.remaining
                    .iter()
                    .map(|p| p.get().to_string())
                    .collect::<Vec<_>>()
                    .join(" → ")
            ));
        }
    }
}
pub(super) fn show(
    ctx: &egui::Context,
    world: &World,
    routing: crate::editor_settings::WireRoutingStyle,
) {
    if !world.project.alife.is_enabled() {
        return;
    }
    if !ctx.egui_wants_keyboard_input()
        && ctx.input_mut(|i| {
            i.consume_key(egui::Modifiers::CTRL | egui::Modifiers::SHIFT, egui::Key::G)
        })
    {
        toggle(ctx);
    }
    let mut state = ctx
        .data_mut(|d| d.get_temp::<GraphState>(id()))
        .unwrap_or_default();
    if !state.open {
        return;
    }
    if !state.initialized {
        state.initialized = true;
        state.show_closed = true;
        state.fit = true;
    }
    let live = world.playing;
    let now = ctx.input(|i| i.time);
    if state.project != world.project_path
        || state.scene != world.scene_path
        || state.was_live != live
    {
        state.project = world.project_path.clone();
        state.scene = world.scene_path.clone();
        state.was_live = live;
        state.snapshot = None;
        state.error = None;
        state.region = None;
        state.portal = None;
        state.agent = None;
        state.fit = true;
    }
    if (state.snapshot.is_none() && state.error.is_none())
        || (live && now - state.last_refresh >= 0.25)
    {
        let fresh = if live {
            world
                .alife_graph_snapshot(state.region, 256)
                .ok_or_else(|| "Нет активной сессии".into())
        } else {
            world.alife_graph_preview()
        };
        match fresh {
            Ok(s) => {
                if state.snapshot.as_ref().is_none_or(|old| {
                    !old.regions
                        .iter()
                        .map(|r| r.id)
                        .eq(s.regions.iter().map(|r| r.id))
                }) {
                    state.fit = true;
                }
                if state
                    .agent
                    .is_some_and(|id| !s.agents.iter().any(|a| a.id == id))
                {
                    state.agent = None;
                }
                if state
                    .portal
                    .is_some_and(|id| !s.portals.iter().any(|p| p.portal.id == id))
                {
                    state.portal = None;
                }
                state.snapshot = Some(Arc::new(s));
                state.error = None;
            }
            Err(e) => {
                state.snapshot = None;
                state.error = Some(e);
            }
        }
        state.overview = world.simulation_lod_overview().map(Arc::new);
        state.last_refresh = now;
    }
    state.spatial_sample = world.simulation_spatial_sample();
    state.selected_channels = state
        .agent
        .map_or_else(Vec::new, |id| world.simulation_entity_channels(id));
    show_window(ctx, &mut state, routing);
    ctx.data_mut(|d| d.insert_temp(id(), state));
}
fn show_window(
    ctx: &egui::Context,
    state: &mut GraphState,
    routing: crate::editor_settings::WireRoutingStyle,
) -> Option<Rect> {
    let mut open = state.open;
    let window = egui::Window::new("Simulation LOD — Глобальный граф")
        .id(id().with("window"))
        .open(&mut open)
        .default_size(Vec2::new(980., 680.))
        .min_width(400.)
        .resizable(true)
        .vscroll(true)
        .show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Вписать граф").clicked() {
                    state.fit = true;
                }
                if ui.button("Обновить").clicked() {
                    state.snapshot = None;
                    state.error = None;
                    state.last_refresh = -100.;
                }
                ui.checkbox(&mut state.show_closed, "Закрытые порталы");
                ui.label(format!("Масштаб {:.0}%", state.zoom * 100.));
            });
            if let Some(sample) = state.spatial_sample {
                ui.label(format!(
                    "Дистанционные зоны ({}, такт {}): {} / {} / {} / {}",
                    if sample.gpu { "GPU" } else { "CPU" },
                    sample.tick.get(),
                    sample.counts[0],
                    sample.counts[1],
                    sample.counts[2],
                    sample.counts[3]
                ));
            }
            if let Some(s) = state.snapshot.clone() {
                ui.label(format!(
                    "{} | такт {} | регионы {} | порталы {} | НПС {} | в мире {}",
                    if s.live {
                        "Симуляция"
                    } else {
                        "Конфигурация"
                    },
                    s.tick,
                    s.regions.len(),
                    s.portals.len(),
                    s.total,
                    s.online
                ));
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(Color32::from_rgb(89, 196, 139), "Загружен");
                    ui.colored_label(Color32::from_rgb(122, 137, 156), "Выгружен");
                    ui.colored_label(Color32::from_rgb(240, 185, 69), "Ожидание");
                    ui.colored_label(Color32::from_rgb(220, 91, 91), "Закрыт");
                    ui.colored_label(Color32::from_rgb(99, 201, 255), "Маршрут выбранного НПС");
                });
                canvas(ui, &s, state, routing);
                details(ui, &s, state);
                super::simulation_lod_ui::entity_channels(ui, &state.selected_channels);
                if let Some(overview) = &state.overview {
                    ui.collapsing("Состояние Simulation LOD", |ui| {
                        super::simulation_lod_ui::overview(ui, overview)
                    });
                }
            } else if let Some(e) = &state.error {
                ui.colored_label(Color32::LIGHT_RED, e);
            }
        });
    state.open = open;
    window.map(|r| r.response.rect)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn alife_global_graph_layout_and_hit_test() {
        let root = RegionId::new(1).unwrap();
        let second = RegionId::new(2).unwrap();
        let isolated = RegionId::new(3).unwrap();
        let mk = |id| AlifeGraphRegion {
            id,
            scene: graphon_alife::AssetUid::new(id.get()).unwrap(),
            name: id.get().to_string(),
            state: None,
            total: 0,
            online: 0,
            threat: 0.,
            owner: String::new(),
            center: None,
        };
        let edge = AlifeGraphPortal {
            portal: graphon_alife::Portal {
                id: PortalId::new(1).unwrap(),
                from: root,
                to: second,
                exit: [0.; 3],
                entry: [0.; 3],
                travel_ticks: 1,
                allowed_classes: 1,
                danger_cost: 0,
                open: true,
            },
            moving: 0,
            waiting: 0,
            capacity: None,
        };
        let s = AlifeGraphSnapshot {
            live: false,
            tick: 0,
            revision: 0,
            primary: root,
            player_region: None,
            regions: vec![mk(root), mk(second), mk(isolated)],
            portals: vec![edge],
            agents: vec![],
            total: 0,
            online: 0,
            selected_total: 0,
        };
        let p = layout(&s);
        assert_eq!(p.len(), 3);
        assert!(p[&root].x < p[&second].x && p[&second].x < p[&isolated].x);
        let graph_node = |id| Rect::from_center_size(p[&id], NODE);
        for routing in [
            crate::editor_settings::WireRoutingStyle::Spline,
            crate::editor_settings::WireRoutingStyle::Manhattan,
            crate::editor_settings::WireRoutingStyle::Subway,
        ] {
            let edge = crate::directed_graph_wire::DirectedWire::between(
                routing.snarl_style(),
                graph_node(root),
                graph_node(second),
                0,
                1,
                1.,
            );
            assert!(edge.distance(edge.midpoint()) < 0.01);
        }
        let ctx = egui::Context::default();
        let mut state = GraphState {
            show_closed: true,
            fit: true,
            ..Default::default()
        };
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000., 700.))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .show(ctx, |ui| canvas(ui, &s, &mut state, Default::default()));
            },
        );
        output.textures_delta.clear();
        assert!(!output.shapes.is_empty());
    }

    #[test]
    fn alife_graph_window_visible_at_small_and_4k_sizes() {
        use crate::world::alife::{AlifeActivityNames, AlifeGraphAgent};
        use graphon_alife::{AiLod, AssetUid, TravelStatus};
        let region = RegionId::new(1).unwrap();
        let other = RegionId::new(2).unwrap();
        let agent = AgentId::new(101).unwrap();
        let long = "Очень длинное название ".repeat(20);
        for size in [Vec2::new(1280., 720.), Vec2::new(3840., 2160.)] {
            let ctx = egui::Context::default();
            ctx.options_mut(|opt| opt.warn_on_id_clash = true);
            let regions = vec![
                AlifeGraphRegion {
                    id: region,
                    scene: AssetUid::new(1).unwrap(),
                    name: long.clone(),
                    state: Some(ResidencyState::Loaded),
                    total: 256,
                    online: 1,
                    threat: 0.,
                    owner: long.clone(),
                    center: None,
                },
                AlifeGraphRegion {
                    id: other,
                    scene: AssetUid::new(2).unwrap(),
                    name: "Рынок".into(),
                    state: Some(ResidencyState::Unloaded),
                    total: 0,
                    online: 0,
                    threat: 0.,
                    owner: "—".into(),
                    center: None,
                },
            ];
            let agents = (101..357)
                .map(|id| AlifeGraphAgent {
                    id: AgentId::new(id).unwrap(),
                    region,
                    lod: AiLod::Full,
                    online: id == 101,
                    health: 100.,
                    names: AlifeActivityNames {
                        goal: long.clone(),
                        action: long.clone(),
                        task: long.clone(),
                    },
                    faction: long.clone(),
                    destination: Some(other),
                    status: Some(TravelStatus::Moving),
                    remaining: Vec::new(),
                    progress: 0.5,
                })
                .collect();
            let snapshot = AlifeGraphSnapshot {
                live: true,
                tick: 42,
                revision: 0,
                primary: region,
                player_region: Some(region),
                regions,
                portals: vec![],
                agents,
                total: 256,
                online: 1,
                selected_total: 256,
            };
            let mut state = GraphState {
                open: true,
                show_closed: true,
                fit: true,
                region: Some(region),
                agent: Some(agent),
                snapshot: Some(Arc::new(snapshot)),
                ..Default::default()
            };
            // No match exercises a visible empty-state row; selected-agent details remain accessible.
            state.filter = "NOT_A_MATCH".into();
            let screen = Rect::from_min_size(Pos2::ZERO, size);
            let mut widths = Vec::new();
            let mut visible = Vec::new();
            for frame_index in 0..5 {
                let mut frame = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        time: Some(frame_index as f64 / 60.),
                        ..Default::default()
                    },
                    |ui| {
                        if let Some(window) = show_window(ui.ctx(), &mut state, Default::default())
                        {
                            widths.push(window.width());
                        }
                    },
                );
                frame.textures_delta.clear();
                visible = frame
                    .shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        egui::Shape::Text(t)
                            if Rect::from_min_size(t.pos, t.galley.size())
                                .intersects(s.clip_rect.intersect(screen)) =>
                        {
                            Some(t.galley.job.text.clone())
                        }
                        _ => None,
                    })
                    .collect();
            }
            for needle in [
                "Вписать граф",
                "Закрытые порталы",
                "Рынок",
                "Поиск по списку:",
                "НПС не найдены",
            ] {
                assert!(
                    visible.iter().any(|t| t.contains(needle)),
                    "{size:?}: missing {needle}: {visible:?}"
                );
            }
            assert!(visible
                .iter()
                .all(|t| !t.contains("First use of") && !t.contains("Second use of")));
            assert!(
                widths.iter().all(|w| *w <= size.x + 12.),
                "window overflow: {widths:?}"
            );
            assert!(
                widths.last().unwrap() - widths[1] < 30.,
                "window grows each frame: {widths:?}"
            );
            // Restore actual rows and verify stable width with 256 long records.
            state.filter.clear();
            for frame_index in 5..10 {
                let mut frame = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        time: Some(frame_index as f64 / 60.),
                        ..Default::default()
                    },
                    |ui| {
                        if let Some(window) = show_window(ui.ctx(), &mut state, Default::default())
                        {
                            widths.push(window.width());
                        }
                    },
                );
                frame.textures_delta.clear();
            }
            assert!(
                widths.last().unwrap() - widths[1] < 30.,
                "long rows enlarge window: {widths:?}"
            );
        }
    }
}
