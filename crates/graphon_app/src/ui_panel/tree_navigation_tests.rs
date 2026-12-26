use super::*;
use egui::{Event, Key, Modifiers, PointerButton, Pos2, Rect};

/// Drive the same two hosts as the editor. All pointer targets come from clipped,
/// visible text rather than hard-coded pixels or a private tree API.
struct Designer {
    ctx: egui::Context,
    session: EditorSession,
    world: World,
    dock: bool,
    dpi: f32,
    time: f64,
    modal: bool,
    labels: Vec<(String, Rect)>,
}

impl Designer {
    fn new(dock: bool, dpi: f32) -> Self {
        let mut session = crate::editor::test_session();
        session.ui_editor_open = true;
        session.ui_editor_docked = dock;
        session.ui_editing = Some(String::new());
        session.ui_panel.ensure_blank();
        for (parent, kind) in [
            ("canvas", KindTemplate::Panel),
            ("panel", KindTemplate::Text),
            ("canvas", KindTemplate::Button),
        ] {
            add_element(&mut session.ui_panel, Some(parent), kind, None);
        }
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|s| s.animation_time = 0.0);
        let mut h = Self {
            ctx,
            session,
            world: World::new(),
            dock,
            dpi,
            time: 0.0,
            modal: false,
            labels: vec![],
        };
        for _ in 0..4 {
            h.frame(vec![], Modifiers::NONE);
        }
        h
    }

    fn frame(&mut self, mut events: Vec<Event>, modifiers: Modifiers) {
        self.time += 1.0 / 60.0;
        events.insert(0, Event::ModifiersChanged(modifiers));
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1440.0, 900.0))),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        raw.viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .native_pixels_per_point = Some(self.dpi);
        let mut out = self.ctx.run_ui(raw, |root| {
            egui::CentralPanel::default().show(root, |ui| {
                if self.dock {
                    docked_ui(ui, &mut self.world, &mut self.session);
                } else {
                    show(ui, &mut self.world, &mut self.session);
                }
            });
            if self.modal {
                egui::Modal::new(egui::Id::new("foreground_guard")).show(root.ctx(), |ui| {
                    ui.label("blocked");
                });
            }
        });
        out.textures_delta.clear();
        let sidebar = self.session.ui_panel.canvas_rect.unwrap().right();
        self.labels = out
            .shapes
            .iter()
            .filter_map(|s| {
                let egui::Shape::Text(t) = &s.shape else {
                    return None;
                };
                let rect = Rect::from_min_size(t.pos, t.galley.size()).intersect(s.clip_rect);
                (rect.is_positive() && rect.left() >= sidebar - 1.0)
                    .then(|| (t.galley.job.text.clone(), rect))
            })
            .collect();
    }
    fn label(&self, name: &str) -> Rect {
        self.labels
            .iter()
            .find(|(s, _)| s == name)
            .unwrap_or_else(|| {
                panic!(
                    "missing visible side label {name:?} (dock={}, dpi={}): {:?}",
                    self.dock, self.dpi, self.labels
                )
            })
            .1
    }
    fn button(&mut self, pos: Pos2, pressed: bool, mods: Modifiers) {
        self.frame(
            vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: mods,
            }],
            mods,
        );
    }
    fn click(&mut self, pos: Pos2, mods: Modifiers) {
        self.frame(vec![Event::PointerMoved(pos)], mods);
        self.button(pos, true, mods);
        self.button(pos, false, mods);
    }
    fn key(&mut self, key: Key, mods: Modifiers) {
        for pressed in [true, false] {
            self.frame(
                vec![Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: mods,
                }],
                mods,
            );
        }
    }
}

#[test]
fn unified_ui_tree_keyboard_selection_focus_and_layout() {
    for dock in [true, false] {
        for dpi in [1.0, 2.0] {
            let mut h = Designer::new(dock, dpi);
            let original = h.session.ui_panel.doc_text();
            let none = Modifiers::NONE;
            h.click(h.label("panel").center(), none);
            assert_eq!(h.session.ui_panel.selected, ["panel"]);
            h.label("Инспектор");
            // Hovering the canvas does not transfer keyboard ownership.
            let canvas = h.session.ui_panel.canvas_rect.unwrap().center();
            h.frame(vec![Event::PointerMoved(canvas)], none);
            h.key(Key::ArrowDown, none);
            assert_eq!(
                h.session.ui_panel.selected,
                ["text"],
                "tree Down must not nudge the canvas"
            );
            assert_eq!(h.session.ui_panel.doc_text(), original);
            h.key(Key::End, Modifiers::SHIFT);
            assert_eq!(h.session.ui_panel.selected, ["text", "button"]);
            h.key(Key::Home, none);
            assert_eq!(h.session.ui_panel.selected, ["canvas"]);
            h.key(Key::ArrowLeft, none);
            assert!(h.session.ui_panel.tree_collapsed.contains("canvas"));
            h.key(Key::ArrowRight, none);
            h.key(Key::ArrowRight, none);
            assert_eq!(h.session.ui_panel.selected, ["panel"]);
            h.click(h.label("button").center(), Modifiers::SHIFT);
            assert_eq!(h.session.ui_panel.selected, ["panel", "text", "button"]);
            h.click(h.label("text").center(), Modifiers::CTRL);
            assert_eq!(h.session.ui_panel.selected, ["panel", "button"]);
            h.click(h.label("Поиск").center(), none);
            h.frame(vec![Event::Text("text".into())], none);
            h.key(Key::End, none);
            assert_eq!(h.session.ui_panel.tree_filter, "text");
            assert_eq!(h.session.ui_panel.selected, ["panel", "button"]);
            assert_eq!(h.session.ui_panel.doc_text(), original);
        }
    }
}

#[test]
fn unified_ui_tree_drag_into_undo_and_invalid_cycle() {
    for dock in [true, false] {
        for dpi in [1.0, 2.0] {
            let mut h = Designer::new(dock, dpi);
            let original = h.session.ui_panel.doc_text();
            let none = Modifiers::NONE;
            let drag = |h: &mut Designer, from: &str, to: &str| {
                let (src, dst) = (h.label(from).center(), h.label(to).center());
                h.frame(vec![Event::PointerMoved(src)], none);
                h.button(src, true, none);
                h.frame(vec![Event::PointerMoved(src + egui::vec2(10.0, 0.0))], none);
                h.frame(vec![Event::PointerMoved(dst)], none);
                h.button(dst, false, none);
            };
            drag(&mut h, "panel", "text");
            assert_eq!(
                h.session.ui_panel.doc_text(),
                original,
                "cycle must not dirty document"
            );
            drag(&mut h, "button", "panel");
            let doc = h.session.ui_panel.doc().unwrap();
            assert_eq!(
                doc.elements[doc.find("button").unwrap()].parent.as_deref(),
                Some("panel")
            );
            h.session.undo(&mut h.world);
            assert_eq!(
                h.session.ui_panel.doc_text(),
                original,
                "one Undo restores both parent and ordering"
            );
        }
    }
}

#[test]
fn unified_ui_tree_canvas_nudge_requires_click_and_modal_blocks_tree() {
    for dock in [true, false] {
        for dpi in [1.0, 2.0] {
            let mut h = Designer::new(dock, dpi);
            let none = Modifiers::NONE;
            let canvas = h.session.ui_panel.canvas_rect.unwrap().center();
            h.frame(vec![Event::PointerMoved(canvas)], none);
            let before = h.session.ui_panel.doc_text();
            h.key(Key::ArrowRight, none);
            assert_eq!(
                h.session.ui_panel.doc_text(),
                before,
                "hover alone must not alter a selected element"
            );
            h.click(canvas, none);
            let name = h.session.ui_panel.single_sel().expect("canvas pick");
            let offsets = |h: &Designer| {
                let doc = h.session.ui_panel.doc().unwrap();
                doc.elements[doc.find(&name).unwrap()].transform.offsets
            };
            let old = offsets(&h);
            h.key(Key::ArrowRight, none);
            let new = offsets(&h);
            assert_eq!(new, [old[0] + 1., old[1], old[2] + 1., old[3]]);
            h.click(h.label("panel").center(), none);
            h.modal = true;
            for _ in 0..3 {
                h.frame(vec![], none);
            }
            let before = h.session.ui_panel.doc_text();
            h.key(Key::End, none);
            assert_eq!(h.session.ui_panel.selected, ["panel"]);
            assert_eq!(h.session.ui_panel.doc_text(), before);
        }
    }
}

#[test]
fn unified_ui_tree_scroll_reveals_end_and_preserves_selection() {
    for dock in [true, false] {
        for dpi in [1.0, 2.0] {
            let mut h = Designer::new(dock, dpi);
            for _ in 0..38 {
                add_element(
                    &mut h.session.ui_panel,
                    Some("canvas"),
                    KindTemplate::Button,
                    None,
                );
            }
            let bottom = h.session.ui_panel.single_sel().unwrap();
            let none = Modifiers::NONE;
            h.frame(vec![], none);
            h.click(h.label("canvas").center(), none);
            assert!(!h.labels.iter().any(|(s, _)| s == &bottom));
            h.key(Key::End, none);
            for _ in 0..10 {
                h.frame(vec![], none);
            }
            let last = h.label(&bottom);
            assert_eq!(h.session.ui_panel.selected, [bottom.clone()]);
            h.frame(vec![Event::PointerMoved(last.center())], none);
            h.frame(
                vec![Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0., 900.),
                    phase: egui::TouchPhase::Move,
                    modifiers: none,
                }],
                none,
            );
            for _ in 0..35 {
                h.frame(vec![], none);
            }
            h.label("canvas");
            assert_eq!(h.session.ui_panel.selected, [bottom]);
        }
    }
}

#[test]
fn unified_ui_tree_edge_drop_moves_the_selected_forest_as_one_undo() {
    for dock in [true, false] {
        for dpi in [1.0, 2.0] {
            let mut h = Designer::new(dock, dpi);
            let none = Modifiers::NONE;
            add_element(
                &mut h.session.ui_panel,
                Some("canvas"),
                KindTemplate::Image,
                None,
            );
            h.frame(vec![], none);
            let original = h.session.ui_panel.doc_text();
            h.click(h.label("panel").center(), none);
            h.click(h.label("button").center(), Modifiers::CTRL);
            let src = h.label("button").center();
            let image = h.label("image");
            let dst = egui::pos2(image.center().x, image.bottom() - 0.5);
            h.frame(vec![Event::PointerMoved(src)], none);
            h.button(src, true, none);
            h.frame(vec![Event::PointerMoved(src + egui::vec2(12., 0.))], none);
            h.frame(vec![Event::PointerMoved(dst)], none);
            h.button(dst, false, none);
            let order: Vec<_> = h
                .session
                .ui_panel
                .doc()
                .unwrap()
                .elements
                .iter()
                .filter(|e| e.parent.as_deref() == Some("canvas"))
                .map(|e| e.name.as_str())
                .collect();
            assert_eq!(order, ["image", "panel", "button"]);
            h.session.undo(&mut h.world);
            assert_eq!(h.session.ui_panel.doc_text(), original);
        }
    }
}

#[test]
fn unified_ui_tree_ctrl_cursor_space_enter_and_filtered_parent() {
    let mut h = Designer::new(true, 1.0);
    h.click(h.label("panel").center(), Modifiers::NONE);
    h.key(Key::ArrowDown, Modifiers::CTRL);
    assert_eq!(h.session.ui_panel.selected, ["panel"]);
    h.key(Key::Space, Modifiers::CTRL);
    assert_eq!(h.session.ui_panel.selected, ["panel", "text"]);
    h.key(Key::Home, Modifiers::NONE);
    h.key(Key::Enter, Modifiers::NONE);
    assert!(h.session.ui_panel.tree_collapsed.contains("canvas"));
    h.key(Key::Enter, Modifiers::NONE);
    assert!(!h.session.ui_panel.tree_collapsed.contains("canvas"));
    h.click(h.label("Поиск").center(), Modifiers::NONE);
    h.frame(vec![Event::Text("text".into())], Modifiers::NONE);
    h.click(h.label("panel").center(), Modifiers::NONE);
    h.key(Key::ArrowLeft, Modifiers::NONE);
    assert_eq!(h.session.ui_panel.selected, ["canvas"]);
    assert!(!h.session.ui_panel.tree_collapsed.contains("panel"));
}

#[test]
fn unified_ui_tree_inspector_rename_retains_identity_and_children() {
    let mut h = Designer::new(true, 1.0);
    h.click(h.label("panel").center(), Modifiers::NONE);
    h.key(Key::ArrowLeft, Modifiers::NONE);
    assert!(h.session.ui_panel.tree_collapsed.contains("panel"));
    h.click(
        h.label("Имя").right_center() + egui::vec2(18., 0.),
        Modifiers::NONE,
    );
    h.key(Key::A, Modifiers::COMMAND | Modifiers::CTRL);
    h.frame(vec![Event::Text("renamed".into())], Modifiers::NONE);
    h.frame(vec![], Modifiers::NONE);
    h.key(Key::Enter, Modifiers::NONE);
    let doc = h.session.ui_panel.doc().unwrap();
    assert!(doc.find("renamed").is_some());
    assert_eq!(
        doc.elements[doc.find("text").unwrap()].parent.as_deref(),
        Some("renamed")
    );
    assert_eq!(h.session.ui_panel.selected, ["renamed"]);
    assert!(h.session.ui_panel.tree_collapsed.contains("renamed"));
}

#[test]
fn unified_ui_tree_large_document_builds_only_visible_row_widgets() {
    for dock in [true, false] {
        for dpi in [1.0, 2.0] {
            let mut h = Designer::new(dock, dpi);
            let rt = h.session.ui_panel.runtime.as_mut().unwrap();
            let proto = rt.doc().elements[rt.doc().find("button").unwrap()].clone();
            for i in 0..1536 {
                let mut e = proto.clone();
                e.name = format!("tree-stress-{i:04}");
                rt.doc_mut().elements.push(e);
            }
            rt.invalidate();
            h.frame(vec![], Modifiers::NONE);
            h.click(h.label("canvas").center(), Modifiers::NONE);
            let drawn = &h.session.ui_panel.tree_nav.drawn;
            let first_id = drawn.iter().find(|(name, _)| name == "canvas").unwrap().1;
            assert!(h.ctx.read_response(first_id).is_some());
            let top = drawn.len();
            assert!(top > 1 && top < 60 && !drawn.iter().any(|(n, _)| n == "tree-stress-1535"));
            h.key(Key::End, Modifiers::NONE);
            for _ in 0..3 {
                h.frame(vec![], Modifiers::NONE);
            }
            h.label("tree-stress-1535");
            assert_eq!(h.session.ui_panel.selected, ["tree-stress-1535"]);
            let drawn = &h.session.ui_panel.tree_nav.drawn;
            let tail_id = drawn
                .iter()
                .find(|(name, _)| name == "tree-stress-1535")
                .unwrap()
                .1;
            let tail = drawn.len();
            assert!(tail < 60 && h.ctx.read_response(tail_id).is_some());
            assert!(
                h.ctx.read_response(first_id).is_none(),
                "offscreen tree did register the first widget"
            );
            h.key(Key::Home, Modifiers::NONE);
            for _ in 0..3 {
                h.frame(vec![], Modifiers::NONE);
            }
            h.label("canvas");
            assert!(h.ctx.read_response(tail_id).is_none());
            eprintln!(
                "UI hierarchy, 1540 rows, dock={dock}, ppp={dpi}: {top} top / {tail} tail widgets"
            );
        }
    }
}
