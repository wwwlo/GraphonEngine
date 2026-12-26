//! Tiled editor workspace. GPU Scene remains a transparent cutout over the existing
//! surface pass; a tile is not a second render target or a second camera.
use super::{dock_panes::DockPane, EditorSession};
use crate::{content_browser::PreviewStore, input_map::InputBindings, world::World};
use egui::{Pos2, Rect, Ui};
use egui_tiles::{Behavior, SimplificationOptions, Tabs, TileId, Tiles, UiResponse};

#[derive(Default)]
pub(super) struct WorkspaceFrame {
    pub(super) scene: Option<Rect>,
    pub(super) browser: Option<Rect>,
    shader_visible: bool,
    designer_visible: bool,
    action: Option<(DockPane, DockAction)>,
}

enum DockAction {
    Close,
    Float,
}

impl WorkspaceFrame {
    /// Apply after floating windows: clicking the pin must not draw a panel
    /// twice in one egui pass (duplicate widget IDs and authoring side effects).
    pub(super) fn apply(self, session: &mut EditorSession) {
        if let Some((pane, action)) = self.action {
            match action {
                DockAction::Close => pane.set_open(session, false),
                DockAction::Float => pane.set_docked(session, false),
            }
        }
    }

    pub(super) fn scene_pointer(&self, ui: &Ui) -> bool {
        self.scene.is_some_and(|rect| {
            ui.input(|i| i.pointer.latest_pos())
                .is_some_and(|p| rect.contains(p))
        })
    }

    fn clear_hidden_canvases(&self, session: &mut EditorSession) {
        // Hidden tabs do not run their body. Their last canvas rectangle must
        // not claim middle-click panning, wheel zoom or asset drops.
        if session.shader_editor_docked && !self.shader_visible {
            session.shader_panel.canvas_view = None;
            session.shader_panel.dock_rect = None;
            session.shader_panel.mmb_down = false;
            session.shader_panel.mmb_last = None;
        }
        if session.ui_editor_docked && !self.designer_visible {
            session.ui_panel.canvas_rect = None;
            session.ui_panel.mmb_down = false;
            session.ui_panel.mmb_last = None;
        }
    }
}

struct WorkspaceUi<'a> {
    world: &'a mut World,
    session: &'a mut EditorSession,
    input: &'a mut InputBindings,
    previews: &'a PreviewStore,
    frame: WorkspaceFrame,
}

impl Behavior<DockPane> for WorkspaceUi<'_> {
    fn pane_ui(&mut self, ui: &mut Ui, _: TileId, pane: &mut DockPane) -> UiResponse {
        let rect = ui.max_rect().intersect(ui.clip_rect());
        if !rect.is_positive() {
            return UiResponse::None;
        }
        // egui_tiles supplies a fresh root Ui per tile, not a parent-nested
        // child. Bound wide graphs, nested panels and scroll areas to this pane.
        ui.set_clip_rect(rect);
        match pane {
            DockPane::Scene => self.frame.scene = Some(rect),
            DockPane::Browser => self.frame.browser = Some(rect),
            DockPane::Shader => self.frame.shader_visible = true,
            DockPane::UiEditor => self.frame.designer_visible = true,
            _ => {}
        }
        if *pane != DockPane::Scene {
            pane.body_ui(ui, self.world, self.session, self.input, self.previews);
        }
        UiResponse::None
    }

    fn tab_title_for_pane(&mut self, pane: &DockPane) -> egui::WidgetText {
        pane.title().into()
    }

    fn simplification_options(&self) -> SimplificationOptions {
        SimplificationOptions {
            all_panes_must_have_tabs: true,
            ..Default::default()
        }
    }

    fn is_tab_closable(&self, tiles: &Tiles<DockPane>, id: TileId) -> bool {
        tiles.get_pane(&id).is_some_and(|p| *p != DockPane::Scene)
    }

    fn on_tab_close(&mut self, tiles: &mut Tiles<DockPane>, id: TileId) -> bool {
        if let Some(&pane) = tiles.get_pane(&id).filter(|p| **p != DockPane::Scene) {
            self.frame.action = Some((pane, DockAction::Close));
        }
        // Keep placement. Reconciliation hides the pane when it is closed
        // and restores it in the same stack when the user opens it again.
        false
    }

    fn top_bar_right_ui(
        &mut self,
        tiles: &Tiles<DockPane>,
        ui: &mut Ui,
        _: TileId,
        tabs: &Tabs,
        _: &mut f32,
    ) {
        if let Some(&pane) = tabs
            .active
            .and_then(|id| tiles.get_pane(&id))
            .filter(|p| **p != DockPane::Scene)
        {
            if ui
                .small_button("↗")
                .on_hover_text(format!("Открепить: {}", pane.title()))
                .clicked()
            {
                self.frame.action = Some((pane, DockAction::Float));
            }
        }
    }

    fn tab_bar_height(&self, style: &egui::Style) -> f32 {
        style.spacing.interact_size.y.max(25.0)
    }
}

fn focus_key() -> egui::Id {
    egui::Id::new("workspace.activate_pane")
}

/// A reveal/open command must bring an already open background tab forward
/// without changing floating placement. One-shot request, scoped to this editor.
pub(crate) fn request_focus(ctx: &egui::Context, pane: DockPane) {
    ctx.data_mut(|d| d.insert_temp(focus_key(), Some(pane)));
    ctx.request_repaint();
}

impl EditorSession {
    pub(crate) fn dock_pane_visible(&self, pane: DockPane) -> bool {
        let (open, docked) = pane.flags(self);
        open && (!docked
            || self.ui_hole_px.is_none()
            || self
                .workspace_dock
                .tree
                .tiles
                .find_pane(&pane)
                .is_some_and(|id| self.workspace_dock.tree.tiles.rect(id).is_some()))
    }
}

/// Four disjoint strips cover the workspace except its scene content; this
/// includes splitters, tab bars, empty space and ALL inactive scene layouts.
fn blockers(area: Rect, scene: Option<Rect>) -> impl Iterator<Item = Rect> {
    let inner = scene.map(|r| r.intersect(area)).filter(Rect::is_positive);
    let mut rects = [Rect::NOTHING; 4];
    if let Some(r) = inner {
        rects = [
            Rect::from_min_max(area.min, Pos2::new(area.max.x, r.min.y)),
            Rect::from_min_max(Pos2::new(area.min.x, r.max.y), area.max),
            Rect::from_min_max(Pos2::new(area.min.x, r.min.y), Pos2::new(r.min.x, r.max.y)),
            Rect::from_min_max(Pos2::new(r.max.x, r.min.y), Pos2::new(area.max.x, r.max.y)),
        ];
    } else {
        rects[0] = area;
    }
    rects.into_iter().filter(Rect::is_positive)
}

pub(super) fn show(
    ui: &mut Ui,
    world: &mut World,
    session: &mut EditorSession,
    input: &mut InputBindings,
    previews: &PreviewStore,
) -> WorkspaceFrame {
    let area = ui.available_rect_before_wrap().intersect(ui.clip_rect());
    let background = ui.painter().add(egui::Shape::Noop);
    let mut dock = std::mem::take(&mut session.workspace_dock);
    dock.sync_sized(session, area.size());
    if let Some(pane) = ui
        .ctx()
        .data_mut(|d| d.remove_temp::<Option<DockPane>>(focus_key()).flatten())
    {
        let (open, docked) = pane.flags(session);
        if open && docked {
            dock.tree
                .make_active(|_, tile| matches!(tile, egui_tiles::Tile::Pane(p) if *p == pane));
        }
    }
    let blocked = super::save_prompt::pending(session) || crate::texture_picker::is_open(ui.ctx());
    if blocked && dock.tree.dragged_id(ui.ctx()).is_some() {
        ui.ctx().stop_dragging();
    }
    let mut behavior = WorkspaceUi {
        world,
        session,
        input,
        previews,
        frame: Default::default(),
    };
    // Do not advance the root UI cursor over the scene: egui-winit treats
    // consumed root space as GUI, even if the tile contains no widget.
    let mut tile_ui = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("tile_workspace")
            .max_rect(area),
    );
    if blocked {
        tile_ui.disable();
    }
    dock.tree.ui(&mut behavior, &mut tile_ui);
    let frame = behavior.frame;
    session.workspace_dock = dock;

    let mut fill = Vec::with_capacity(4);
    for rect in blockers(area, frame.scene) {
        fill.push(egui::Shape::rect_filled(rect, 0.0, ui.visuals().panel_fill));
        session.ui_rects.push(rect);
    }
    ui.painter().set(background, egui::Shape::Vec(fill));
    let ppp = ui.pixels_per_point();
    session.ui_hole_px = Some(frame.scene.map_or([0.0; 4], |r| {
        [
            r.left() * ppp,
            r.top() * ppp,
            r.width() * ppp,
            r.height() * ppp,
        ]
    }));
    frame.clear_hidden_canvases(session);
    frame
}

#[cfg(test)]
mod tests;
