//! Pointer-driven layout regression tests. No programmatic tree moves, tab selection,
//! splitter changes, or forced widget responses: all targets come from the painted UI.
use super::{show, DockPane, EditorSession, InputBindings, PreviewStore, World};
use crate::content_browser::{self, AssetKind, DragAsset};
use crate::editor::{save_prompt, windows};
use egui::{pos2, vec2, Context, Event, FullOutput, Modifiers, PointerButton, Pos2, Rect};
use egui_tiles::TileId;

const SIZE: egui::Vec2 = vec2(1280.0, 760.0);

struct Fixture {
    ctx: Context,
    session: EditorSession,
    world: World,
    input: InputBindings,
    previews: PreviewStore,
    tick: u32,
    scale: f32,
    labels: Vec<(String, Rect)>,
    scene: Option<Rect>,
    browser: Option<Rect>,
    scene_pointer: bool,
    history_rail_icon: Option<Pos2>,
}

impl Fixture {
    fn new(scale: f32, open: &[DockPane]) -> Self {
        let ctx = Context::default();
        ctx.all_styles_mut(|s| s.animation_time = 0.0);
        let mut session = crate::editor::test_session();
        for p in DockPane::ALL {
            if p != DockPane::Scene {
                // Initial panel flags only. Subsequent interactions exercise the real tabs.
                p.set_docked(&mut session, true);
                p.set_open(&mut session, open.contains(&p));
            }
        }
        let mut f = Self {
            ctx,
            session,
            world: World::from_scene(&crate::scene::SceneData::empty()),
            input: Default::default(),
            previews: Default::default(),
            tick: 0,
            scale,
            labels: vec![],
            scene: None,
            browser: None,
            scene_pointer: false,
            history_rail_icon: None,
        };
        f.settle();
        f
    }

    fn frame(&mut self, events: Vec<Event>) {
        self.tick += 1;
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SIZE)),
            time: Some(f64::from(self.tick) / 60.0),
            events,
            ..Default::default()
        };
        raw.viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .native_pixels_per_point = Some(self.scale);
        let mut rail_rect = Rect::NOTHING;
        let mut full = self.ctx.run_ui(raw, |ui| {
            let restore = save_prompt::mask_background(ui, &self.session);
            self.session.ui_rects.clear();
            content_browser::begin_asset_drag_frame(ui, &mut self.session.browser);
            self.session.browser.win_px = (SIZE.x * self.scale, SIZE.y * self.scale);
            rail_rect = crate::rails::right_rail_ui(ui, &mut self.session).unwrap();
            self.session.ui_rects.push(rail_rect);
            let f = show(
                ui,
                &mut self.world,
                &mut self.session,
                &mut self.input,
                &self.previews,
            );
            self.scene_pointer = f.scene_pointer(ui);
            self.scene = f.scene;
            self.browser = f.browser;
            windows::history_float_ui(ui, &mut self.world, &mut self.session);
            f.apply(&mut self.session);
            content_browser::asset_drag_overlay(ui, &self.world, &self.session);
            if ui.input(|i| i.pointer.primary_released()) {
                let pos = ui.pointer_interact_pos();
                content_browser::drop_payload(ui, &mut self.world, &mut self.session, pos);
            }
            restore(ui);
            save_prompt::draw(ui, &mut self.world, &mut self.session, &self.previews);
        });
        self.labels = labels(&full);
        assert!(
            self.history_bodies() <= 1,
            "History rendered twice on transition frame {}",
            self.tick
        );
        // History uses a radius-7 clock; use the actual painted rail icon as our hit target.
        self.history_rail_icon = full.shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Circle(c) if c.radius == 7.0 && rail_rect.contains(c.center) => {
                Some(c.center)
            }
            _ => None,
        });
        full.textures_delta.clear();
        assert_eq!(self.ctx.pixels_per_point(), self.scale);
    }

    fn settle(&mut self) {
        for _ in 0..3 {
            self.frame(vec![]);
        }
    }

    fn text_rect(&self, name: &str) -> Rect {
        self.labels
            .iter()
            .find(|(s, _)| s == name)
            .unwrap_or_else(|| {
                panic!(
                    "missing visible label {name:?}; painted labels: {:?}",
                    self.labels
                )
            })
            .1
    }

    fn has_text(&self, text: &str) -> bool {
        self.labels.iter().any(|(s, _)| s == text)
    }

    fn history_bodies(&self) -> usize {
        self.labels
            .iter()
            .filter(|(s, _)| s.starts_with("шагов: "))
            .count()
    }

    fn id(&self, p: DockPane) -> TileId {
        self.session
            .workspace_dock
            .tree
            .tiles
            .find_pane(&p)
            .unwrap()
    }

    fn parent(&self, p: DockPane) -> TileId {
        self.session
            .workspace_dock
            .tree
            .tiles
            .parent_of(self.id(p))
            .unwrap()
    }

    fn pane_rect(&self, p: DockPane) -> Rect {
        self.session
            .workspace_dock
            .tree
            .tiles
            .rect(self.id(p))
            .unwrap_or_else(|| panic!("{p:?} should be active"))
    }

    fn tab_order(&self, p: DockPane) -> Vec<DockPane> {
        let tiles = &self.session.workspace_dock.tree.tiles;
        tiles
            .get_container(self.parent(p))
            .unwrap()
            .children()
            .filter_map(|id| tiles.get_pane(id).copied())
            .collect()
    }

    fn pointer(&mut self, pos: Pos2, pressed: bool) {
        self.frame(vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]);
    }

    fn click(&mut self, p: Pos2) {
        self.frame(vec![Event::PointerMoved(p)]);
        self.pointer(p, true);
        self.pointer(p, false);
        self.settle();
    }

    fn drag(&mut self, from: Pos2, to: Pos2) {
        self.frame(vec![Event::PointerMoved(from)]);
        self.pointer(from, true);
        for i in 1..=8 {
            self.frame(vec![Event::PointerMoved(from.lerp(to, i as f32 / 8.0))]);
        }
        self.pointer(to, false);
        self.settle();
    }

    fn drag_asset_to(&mut self, pos: Pos2) {
        // Begin a normal egui asset payload; the following preview and release are
        // the production handlers. No disk-backed assets are necessary.
        self.pointer(pos, true);
        egui::DragAndDrop::set_payload(
            &self.ctx,
            DragAsset {
                key: "missing.gmat".into(),
                rel: String::new(),
                label: "QA material".into(),
                kind: AssetKind::Material,
            },
        );
        self.frame(vec![Event::PointerMoved(pos)]);
        self.pointer(pos, false);
    }

    fn assert_scene_clear(&self) {
        let r = self.scene.unwrap();
        let tile_rect = self.pane_rect(DockPane::Scene);
        // egui 0.36: add_enabled_ui creates its child from available_rect_before_wrap()
        // (1/32-point GUI grid), while the painter clip is the original raw tile.
        // Match the exact intersection and ALSO require identical physical pixel edges.
        use egui::emath::GuiRounding as _;
        assert_eq!(r, tile_rect.round_ui().intersect(tile_rect));
        for (tile_edge, clip_edge) in [
            (tile_rect.left(), r.left()),
            (tile_rect.top(), r.top()),
            (tile_rect.right(), r.right()),
            (tile_rect.bottom(), r.bottom()),
        ] {
            let (tile_px, clip_px) = (tile_edge * self.scale, clip_edge * self.scale);
            assert_eq!(
                tile_px.round(),
                clip_px.round(),
                "one-pixel layout discrepancy"
            );
        }
        assert!(r.is_positive());
        assert_eq!(
            self.session.ui_hole_px,
            Some([r.left(), r.top(), r.width(), r.height()].map(|x| x * self.scale))
        );
        for blocker in &self.session.ui_rects {
            assert!(
                !blocker.intersect(r.shrink(1.0)).is_positive(),
                "panel leaked into scene: {blocker:?} vs {r:?}"
            );
        }
        for (text, label) in &self.labels {
            if text.starts_with("шагов: ") || text.contains("Ctrl+Z") {
                assert!(
                    !label.intersect(r.shrink(1.0)).is_positive(),
                    "History paint overlaps Scene: {label:?}"
                );
            }
        }
        let tile = self.text_rect(DockPane::Scene.title()).center();
        assert!(
            self.session.ui_rects.iter().any(|r| r.contains(tile)),
            "tab bar is not a camera target"
        );
    }
}

fn labels(full: &FullOutput) -> Vec<(String, Rect)> {
    full.shapes
        .iter()
        .filter_map(|s| {
            let egui::Shape::Text(t) = &s.shape else {
                return None;
            };
            let r = Rect::from_min_size(t.pos, t.galley.size());
            s.clip_rect
                .contains(r.center())
                .then(|| (t.galley.job.text.clone(), r))
        })
        .collect()
}

#[test]
fn dragging_tabs_between_stacks_reorders_and_gates_scene_input() {
    for scale in [1.0, 2.0] {
        let mut f = Fixture::new(scale, &[DockPane::History]);
        f.assert_scene_clear();
        assert_eq!(f.history_bodies(), 1);
        let old_scene = f.scene.unwrap();
        assert_ne!(f.parent(DockPane::History), f.parent(DockPane::Scene));
        f.drag(
            f.text_rect(DockPane::History.title()).center(),
            old_scene.center(),
        );
        assert_eq!(
            f.parent(DockPane::History),
            f.parent(DockPane::Scene),
            "center drop should make tabs"
        );
        f.click(f.text_rect(DockPane::History.title()).center());
        assert_eq!(f.history_bodies(), 1);
        assert_eq!(f.scene, None);
        assert_eq!(f.session.ui_hole_px, Some([0.0; 4]));
        let p = f.pane_rect(DockPane::History).center();
        f.frame(vec![Event::PointerMoved(p)]);
        assert!(!f.scene_pointer && f.session.ui_rects.iter().any(|r| r.contains(p)));
        let toast_count = f.session.toasts.len();
        f.drag_asset_to(p);
        assert_eq!(
            f.session.toasts.len(),
            toast_count,
            "hidden scene must never handle a drop"
        );
        let before = f.tab_order(DockPane::History);
        let h_idx = before.iter().position(|p| *p == DockPane::History).unwrap();
        let s_idx = before.iter().position(|p| *p == DockPane::Scene).unwrap();
        let scene_tab = f.text_rect(DockPane::Scene.title());
        let target = if h_idx > s_idx {
            scene_tab.left_center() - vec2(6.0, 0.0)
        } else {
            scene_tab.right_center() + vec2(22.0, 0.0)
        };
        f.drag(f.text_rect(DockPane::History.title()).center(), target);
        assert_eq!(f.parent(DockPane::History), f.parent(DockPane::Scene));
        assert_ne!(f.tab_order(DockPane::History), before);
        f.click(f.text_rect(DockPane::Scene.title()).center());
        f.assert_scene_clear();
        assert_eq!(f.history_bodies(), 0, "inactive tab body must not paint");
        let p = f.scene.unwrap().center();
        f.frame(vec![Event::PointerMoved(p)]);
        assert!(f.scene_pointer);
        assert!(
            !f.ctx.is_pointer_over_egui(),
            "egui must return bare Scene to the engine input collector"
        );
        f.frame(vec![Event::PointerMoved(scene_tab.center())]);
        assert!(!f.scene_pointer);
        assert!(f.session.dock_pane_visible(DockPane::Scene));
        assert!(!f.session.dock_pane_visible(DockPane::History));
        crate::editor::focus_dock_pane(&f.ctx, DockPane::History);
        f.settle();
        assert!(f.session.dock_pane_visible(DockPane::History));
        assert!(!f.session.dock_pane_visible(DockPane::Scene));
        f.click(f.text_rect(DockPane::Scene.title()).center());
        assert!(
            f.session.dock_pane_visible(DockPane::Scene),
            "one-shot focus must not steal next click"
        );
    }
}

#[test]
fn edge_drop_creates_split_and_real_splitter_drag_resizes_scene() {
    for scale in [1.0, 2.0] {
        let mut f = Fixture::new(scale, &[DockPane::History, DockPane::Browser]);
        let s = f.scene.unwrap();
        let before = f.browser.unwrap();
        let target = pos2(s.left() + s.width() * 0.75, s.center().y);
        f.drag(f.text_rect(DockPane::Browser.title()).center(), target);
        let scene = f.scene.unwrap();
        let browser = f.browser.unwrap();
        assert!(browser.left() >= scene.right()-0.5 && (browser.center().y-scene.center().y).abs() < 5.0,
            "browser must move to the right of scene: before={before:?}, after={browser:?} scene={scene:?}");
        f.assert_scene_clear();
        assert!(!browser.intersect(scene.shrink(0.5)).is_positive());
        let seam = pos2(0.5 * (scene.right() + browser.left()), scene.center().y);
        let old_width = scene.width();
        f.drag(seam, seam + vec2(-62.0, 0.0));
        assert!(
            old_width - f.scene.unwrap().width() > 35.0,
            "splitter failed to move"
        );
        f.assert_scene_clear();
        // Existing asset finalizer must consult the new scene location even if
        // Browser is alongside it, not underneath. A material with no selection
        // produces a warning in the scene only; it cannot change the world.
        f.session.selected = None;
        let n = f.session.toasts.len();
        let inside = f.scene.unwrap().center();
        f.drag_asset_to(inside);
        assert_eq!(
            f.session.toasts.len(),
            n + 1,
            "scene should consume the material drop"
        );
        let outside = f.text_rect(DockPane::History.title()).center();
        f.drag_asset_to(outside);
        assert_eq!(
            f.session.toasts.len(),
            n + 1,
            "panel chrome must not become a scene drop target"
        );
    }
}

#[test]
fn close_reopen_undock_redock_and_save_modal_use_real_controls() {
    for scale in [1.0, 2.0] {
        let mut f = Fixture::new(scale, &[DockPane::History]);
        let home = f.parent(DockPane::History);
        // Actual painted cross lies 4pt after title + half its 12pt touch target.
        let close = f.text_rect(DockPane::History.title()).right_center() + vec2(10.0, 0.0);
        f.click(close);
        assert_eq!(DockPane::History.flags(&f.session), (false, true));
        assert!(!f.has_text(DockPane::History.title()));
        assert_eq!(f.history_bodies(), 0);
        f.click(
            f.history_rail_icon
                .expect("History rail icon should survive closing the tab"),
        );
        assert!(f.session.history_open);
        assert_eq!(home, f.parent(DockPane::History));
        assert_eq!(f.history_bodies(), 1);

        f.session.shader_close_pending = true;
        f.settle();
        assert_eq!(
            f.ctx.memory(|m| m.top_modal_layer()).unwrap().id,
            egui::Id::new("shader_guard")
        );
        f.click(close);
        assert!(f.session.history_open && f.session.shader_close_pending);
        f.click(f.text_rect("Отмена").center());
        assert!(!f.session.shader_close_pending && f.session.history_open);

        let undock = f.text_rect("↗").center();
        f.click(undock);
        assert_eq!(DockPane::History.flags(&f.session), (true, false));
        assert_eq!(f.history_bodies(), 1, "exactly one floating body");
        let [x, y, w, _] = f.session.float_rect_of(DockPane::History.title()).unwrap();
        let pin = pos2(x + w - crate::theme::PIN_OVERLAY_OFFSET - 9.0, y + 13.0);
        f.click(pin);
        assert_eq!(DockPane::History.flags(&f.session), (true, true));
        assert_eq!(f.history_bodies(), 1, "exactly one docked body");
        assert_eq!(home, f.parent(DockPane::History));
        f.assert_scene_clear();
    }
}

#[test]
fn inactive_shader_canvas_does_not_capture_input_and_dirty_close_asks_before_discard() {
    for scale in [1.0, 2.0] {
        let mut f = Fixture::new(scale, &[DockPane::Browser, DockPane::Shader]);
        let graph_tab = f.text_rect(DockPane::Shader.title()).center();
        f.click(graph_tab);
        assert!(f.session.dock_pane_visible(DockPane::Shader));
        assert!(f.browser.is_none());
        let canvas = f
            .session
            .shader_panel
            .canvas_view
            .expect("active Shader must register its real canvas")
            .1;
        assert!(f
            .pane_rect(DockPane::Shader)
            .expand(1.0)
            .contains(canvas.center()));
        f.session.shader_panel.dirty = true;
        let close = f.text_rect(DockPane::Shader.title()).right_center() + vec2(10.0, 0.0);
        f.click(close);
        assert!(f.session.shader_editor_open && f.session.shader_close_pending);
        assert_eq!(
            f.ctx.memory(|m| m.top_modal_layer()).unwrap().id,
            egui::Id::new("shader_guard")
        );
        f.click(f.text_rect("Отмена").center());
        assert!(f.session.shader_panel.dirty && !f.session.shader_close_pending);
        f.click(f.text_rect(DockPane::Browser.title()).center());
        assert!(f.browser.is_some() && !f.session.dock_pane_visible(DockPane::Shader));
        assert!(f.session.shader_panel.canvas_view.is_none());
        assert!(f.session.shader_panel.dock_rect.is_none() && !f.session.shader_panel.mmb_down);
        f.click(f.text_rect(DockPane::Shader.title()).center());
        assert!(f.session.shader_panel.dirty && f.session.shader_panel.canvas_view.is_some());
    }
}
