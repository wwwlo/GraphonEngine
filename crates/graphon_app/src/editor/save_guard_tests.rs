//! Exercise real editor guards against a dock, a floating window and pointer events.
use super::*;

fn screen() -> egui::Rect {
    egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(740.0, 420.0))
}

struct Fixture {
    session: EditorSession,
    world: World,
    ctx: egui::Context,
    previews: crate::content_browser::PreviewStore,
    ticks: u32,
    texture: String,
    floating: bool,
    background_clicks: usize,
    background_keys: usize,
    button: egui::Pos2,
}

impl Fixture {
    fn new(floating: bool, zoom: f32) -> Self {
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|s| s.animation_time = 0.0);
        ctx.set_zoom_factor(zoom);
        Self {
            session: crate::editor::test_session(),
            world: World::new(),
            ctx,
            previews: Default::default(),
            ticks: 0,
            texture: String::new(),
            floating,
            background_clicks: 0,
            background_keys: 0,
            button: egui::Pos2::ZERO,
        }
    }

    fn frame(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
        self.ticks += 1;
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(screen());
        raw.time = Some(self.ticks as f64 / 60.0);
        raw.events = events;
        let mut out = self.ctx.run_ui(raw, |ui| {
            let restore_input = crate::editor::save_prompt::mask_background(ui, &self.session);
            let mut background = |ui: &mut egui::Ui| {
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    self.background_keys += 1;
                }
                ui.label("Background editor");
                crate::texture_picker::path_field(
                    ui,
                    egui::Id::new("background-picker"),
                    &mut self.texture,
                    crate::texture_picker::Options::required("Choose texture"),
                    || vec!["procedural:soft".into()],
                );
                let r = ui.button("Background action");
                self.button = r.rect.center();
                if r.clicked() {
                    self.background_clicks += 1;
                }
            };
            if self.floating {
                egui::Window::new("Floating panel")
                    .fixed_pos(egui::pos2(8.0, 10.0))
                    .show(ui, background);
            } else {
                egui::Panel::left("Dock")
                    .exact_size(150.0)
                    .show(ui, &mut background);
            }
            restore_input(ui);
            crate::editor::save_prompt::draw(
                ui,
                &mut self.world,
                &mut self.session,
                &self.previews,
            );
        });
        out.textures_delta.clear();
        out
    }

    fn click(&mut self, pos: egui::Pos2) {
        for pressed in [true, false] {
            self.frame(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
        }
    }

    fn escape(&mut self) {
        self.frame(vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
    }
}

fn probe(out: &egui::FullOutput, viewport: egui::Rect) -> (usize, Vec<(String, egui::Pos2)>) {
    let mut backdrops = 0;
    let mut labels = Vec::new();
    for s in &out.shapes {
        match &s.shape {
            egui::epaint::Shape::Rect(r)
                if r.fill == egui::Color32::from_black_alpha(100)
                    && r.rect
                        .intersect(s.clip_rect)
                        .contains_rect(viewport.shrink(2.0)) =>
            {
                backdrops += 1
            }
            egui::epaint::Shape::Text(t) => {
                let r = egui::Rect::from_min_size(t.pos, t.galley.size());
                if s.clip_rect.contains(r.center()) {
                    labels.push((t.galley.job.text.clone(), r.center()))
                }
            }
            _ => {}
        }
    }
    (backdrops, labels)
}

#[test]
fn save_dialog_is_a_single_foreground_modal_over_dock_and_floating_panels() {
    for zoom in [1.0, 2.0] {
        for floating in [false, true] {
            let mut f = Fixture::new(floating, zoom);
            for _ in 0..4 {
                f.frame(vec![]);
            }
            f.click(f.button);
            assert_eq!(
                f.background_clicks, 1,
                "negative control: background button works"
            );
            for guard in [
                "scene_guard",
                "shader_guard",
                "ui_document_guard",
                "sequence_draft_guard",
            ] {
                match guard {
                    "scene_guard" => {
                        f.session.pending_guard = Some(crate::editor::PendingGuard {
                            action: GuardAction::Quit,
                        })
                    }
                    "shader_guard" => f.session.shader_close_pending = true,
                    "ui_document_guard" => {
                        f.session.ui_close_pending = Some(crate::editor::UiCloseAction::Quit)
                    }
                    _ => {
                        f.session.sequence_draft =
                            Some(crate::sequence::SequenceAsset::new_empty("draft"));
                        crate::sequence_editor::request_open_sequence(
                            &f.world,
                            &mut f.session,
                            "other.geseq".into(),
                        );
                        assert!(f.session.sequence_editor.has_pending_draft());
                    }
                }
                for _ in 0..3 {
                    f.frame(vec![]);
                }
                let full = f.frame(vec![]);
                let (backdrops, labels) = probe(&full, f.ctx.content_rect());
                assert_eq!(backdrops, 1, "{guard}, zoom={zoom}, floating={floating}: missing viewport-sized texture-picker backdrop");
                assert_eq!(
                    f.ctx.memory(|m| m.top_modal_layer()),
                    Some(egui::LayerId::new(
                        egui::Order::Foreground,
                        egui::Id::new(guard)
                    ))
                );
                let buttons: &[&str] = if guard == "sequence_draft_guard" {
                    &["Не сохранять", "Отмена"]
                } else {
                    &["Сохранить", "Не сохранять", "Отмена"]
                };
                for &button in buttons {
                    assert!(
                        labels
                            .iter()
                            .any(|(s, p)| s.contains(button) && f.ctx.content_rect().contains(*p)),
                        "{guard}: missing {button}"
                    );
                }
                f.click(f.button);
                assert_eq!(f.background_clicks, 1, "click leaked through {guard}");
                f.escape();
                assert!(
                    f.session.pending_guard.is_none()
                        && !f.session.shader_close_pending
                        && f.session.ui_close_pending.is_none(),
                    "Escape cancels {guard}"
                );
                assert!(
                    !f.session.quit_confirmed && !f.session.sequence_editor.has_pending_draft()
                );
                assert_eq!(f.background_keys, 0, "raw Escape reached the background");
                for _ in 0..2 {
                    f.frame(vec![]);
                }
            }
            f.click(f.button);
            assert_eq!(
                f.background_clicks, 2,
                "background is restored after cancel"
            );
        }
    }
}

#[test]
fn queued_guards_require_separate_decisions() {
    let mut f = Fixture::new(true, 1.0);
    f.session.pending_guard = Some(crate::editor::PendingGuard {
        action: GuardAction::Quit,
    });
    f.session.ui_close_pending = Some(crate::editor::UiCloseAction::Quit);
    f.session.shader_close_pending = true;
    for (id, button) in [
        ("scene_guard", "Отмена"),
        ("ui_document_guard", "Отмена"),
        ("shader_guard", "Не сохранять"),
    ] {
        for _ in 0..4 {
            f.frame(vec![]);
        }
        let full = f.frame(vec![]);
        let (count, labels) = probe(&full, f.ctx.content_rect());
        assert_eq!(count, 1);
        assert_eq!(
            f.ctx.memory(|m| m.top_modal_layer()).unwrap().id,
            egui::Id::new(id)
        );
        let pos = labels.iter().find(|(s, _)| s == button).unwrap().1;
        f.click(pos);
        assert!(!f.session.quit_confirmed);
    }
    assert!(!crate::editor::save_prompt::pending(&f.session));
}

#[test]
fn opening_frame_does_not_finish_a_background_press_or_forward_enter() {
    let mut f = Fixture::new(false, 1.0);
    for _ in 0..4 {
        f.frame(vec![]);
    }
    let pos = f.button;
    let press = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    f.frame(vec![egui::Event::PointerMoved(pos), press(true)]);
    // WM_CLOSE arrives between background press and release; Enter arrives in the same pass.
    f.session.pending_guard = Some(crate::editor::PendingGuard {
        action: GuardAction::Quit,
    });
    f.frame(vec![
        press(false),
        egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        },
    ]);
    assert_eq!(f.background_clicks, 0);
    assert!(f.session.pending_guard.is_some() && !f.session.quit_confirmed);
}

#[test]
fn nested_texture_picker_resumes_only_after_dismissing_save() {
    let mut f = Fixture::new(false, 1.0);
    for _ in 0..4 {
        f.frame(vec![]);
    }
    let full = f.frame(vec![]);
    let (_, labels) = probe(&full, f.ctx.content_rect());
    f.click(
        labels
            .iter()
            .find(|(s, _)| s == "Choose texture")
            .unwrap()
            .1,
    );
    for _ in 0..4 {
        f.frame(vec![]);
    }
    assert!(crate::texture_picker::is_open(&f.ctx));
    let picker_layer = f.ctx.memory(|m| m.top_modal_layer()).unwrap();
    f.session.shader_close_pending = true;
    for _ in 0..4 {
        f.frame(vec![]);
    }
    let full = f.frame(vec![]);
    assert_eq!(probe(&full, f.ctx.content_rect()).0, 1);
    assert_eq!(
        f.ctx.memory(|m| m.top_modal_layer()).unwrap().id,
        egui::Id::new("shader_guard")
    );
    f.escape();
    assert!(!f.session.shader_close_pending);
    for _ in 0..4 {
        f.frame(vec![]);
    }
    assert_eq!(f.ctx.memory(|m| m.top_modal_layer()), Some(picker_layer));
    assert!(crate::texture_picker::is_open(&f.ctx));
    f.escape();
    assert!(!crate::texture_picker::is_open(&f.ctx));
}
