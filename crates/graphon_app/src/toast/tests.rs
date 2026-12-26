//! Exercise the real “Show in Browser” action on a missing asset, its error notification,
//! and the compositor used by the editor. The test only reads the project.
use super::*;
use egui::{pos2, vec2, Context, Event, FullOutput, Modifiers, PointerButton, Pos2, Rect};
use std::time::{Duration, Instant};

const SHOW: &str = "Показать в браузере";
const MISSING: &str = "__absent_toast_test__.gsg";

struct Editor {
    ctx: Context,
    session: crate::editor::EditorSession,
    assets: crate::asset_ids::AssetRegistry,
    floating: bool,
    scale: f32,
    time: f64,
    age: Option<Duration>,
    underlying_control: Option<Rect>,
    underlying_clicks: usize,
}

impl Editor {
    fn new(floating: bool, scale: f32) -> Self {
        Self {
            ctx: Context::default(),
            session: crate::editor::test_session(),
            assets: crate::asset_ids::AssetRegistry::empty(),
            floating,
            scale,
            time: 0.0,
            age: None,
            underlying_control: None,
            underlying_clicks: 0,
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        self.time += 0.25;
        let mut input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000., 700.))),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        input
            .viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .native_pixels_per_point = Some(self.scale);
        let mut full = self.ctx.run_ui(input, |ui| {
            let show =
                |ui: &mut egui::Ui| crate::content_browser::reveal_graph_button(ui, Some(MISSING));
            if self.floating {
                egui::Window::new("Graph")
                    .fixed_pos(pos2(32., 24.))
                    .show(ui.ctx(), show);
            } else {
                egui::Panel::left("Graph").show(ui, show);
            }
            if let Some(rect) = self.underlying_control {
                if ui
                    .put(rect, egui::Button::new("Under the notification"))
                    .clicked()
                {
                    self.underlying_clicks += 1;
                }
            }
            crate::content_browser::flush_reveal(ui.ctx(), &mut self.session, &self.assets);
            // Pin the latest toast's age immediately before the production call. The test
            // never sleeps and the event/first-pass warmup cannot accidentally age it out.
            if let (Some(age), Some(last)) = (self.age, self.session.toasts.last_mut()) {
                last.born = Instant::now() - age;
            }
            draw_toasts(ui.ctx(), &mut self.session.toasts);
        });
        full.textures_delta.clear();
        full
    }

    fn set_age(&mut self, ms: u64) {
        self.age = Some(Duration::from_millis(ms));
    }

    fn settle(&mut self) -> FullOutput {
        for _ in 0..3 {
            self.frame(vec![]);
        }
        self.frame(vec![])
    }

    fn click(&mut self, p: Pos2) {
        self.frame(vec![Event::PointerMoved(p)]);
        for pressed in [true, false] {
            self.frame(vec![Event::PointerButton {
                pos: p,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }]);
        }
        self.frame(vec![Event::PointerGone]);
    }
}

fn label(full: &FullOutput, needle: &str) -> Option<Rect> {
    full.shapes.iter().find_map(|s| {
        let egui::Shape::Text(t) = &s.shape else {
            return None;
        };
        let r = Rect::from_min_size(t.pos, t.galley.size());
        (s.clip_rect.contains(r.center()) && t.galley.job.text.contains(needle)).then_some(r)
    })
}

fn galley(full: &FullOutput, name: &str) -> std::sync::Arc<egui::Galley> {
    full.shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.job.text.contains(name) => Some(t.galley.clone()),
            _ => None,
        })
        .expect("notification text")
}

fn toast_frame(full: &FullOutput, name: &str) -> (Rect, u8) {
    let label = label(full, name).unwrap_or_else(|| panic!("toast {name:?} not visible"));
    full.shapes
        .iter()
        .filter_map(|s| {
            let egui::Shape::Rect(r) = &s.shape else {
                return None;
            };
            (r.stroke.width == 1. && r.rect.contains(label.center()))
                .then_some((r.rect, r.stroke.color.a()))
        })
        .min_by(|a, b| a.0.area().total_cmp(&b.0.area()))
        .expect("notification frame")
}

fn delay(full: &FullOutput) -> Duration {
    full.viewport_output[&egui::ViewportId::ROOT].repaint_delay
}

#[test]
fn reveal_error_animates_each_toast_without_moving_layout_or_eating_clicks() {
    for floating in [false, true] {
        for scale in [1., 2.] {
            let mut editor = Editor::new(floating, scale);
            editor
                .session
                .add_toast(Kind::Success, "previous notification");
            editor.set_age(600);
            let before = editor.settle();
            let button = label(&before, SHOW).expect("Show in Browser button");
            editor.click(button.center());
            assert_eq!(
                editor.session.toasts.len(),
                2,
                "actual click must create an error"
            );
            // Prewarm the two-row anchored stack before inspecting paint, not a sizing pass.
            editor.settle();
            editor.set_age(30);
            let enter = editor.frame(vec![]);
            editor.set_age(700);
            let hold = editor.settle();
            editor.set_age(2740);
            let exit = editor.frame(vec![]);
            let (r, a) = toast_frame(&enter, MISSING);
            let (solid_r, solid_a) = toast_frame(&hold, MISSING);
            let (out_r, out_a) = toast_frame(&exit, MISSING);
            assert!(
                a > 0 && a < solid_a,
                "new toast must fade independently: enter={a}, hold={solid_a}"
            );
            assert!(
                out_a < solid_a,
                "fading toast must remain at the same position"
            );
            assert_eq!((r, out_r), (solid_r, solid_r));
            assert_eq!(toast_frame(&enter, "previous notification").1, 255);
            assert_eq!(button, label(&exit, SHOW).unwrap());
            assert_ne!(
                editor.ctx.layer_id_at(solid_r.center()).map(|l| l.id),
                Some(egui::Id::new("editor_toasts")),
                "passive notification must not claim the pointer layer"
            );
            // Paint-only: no new text layout cache key and no second layout pass as opacity changes.
            let cached = galley(&hold, MISSING);
            for frame in [&enter, &exit] {
                assert!(std::sync::Arc::ptr_eq(&cached, &galley(frame, MISSING)));
                assert_eq!(frame.platform_output.num_completed_passes, 1);
            }
            assert_eq!(editor.ctx.pixels_per_point(), scale);
            editor.set_age(700);
            editor.underlying_control =
                Some(Rect::from_center_size(solid_r.center(), vec2(160., 26.)));
            editor.settle();
            editor.click(solid_r.center());
            assert_eq!(
                editor.underlying_clicks, 1,
                "actual pointer through visible toast"
            );
        }
    }
}

#[test]
fn stable_notifications_schedule_one_deadline_not_a_frame_loop() {
    let mut editor = Editor::new(false, 1.);
    assert_eq!(
        delay(&editor.settle()),
        Duration::MAX,
        "idle editor fixture"
    );
    editor.session.add_toast(Kind::Success, "saved");
    editor.set_age(600);
    let hold = editor.settle();
    let wait = delay(&hold);
    assert!(
        wait > Duration::from_secs(1) && wait < Duration::from_millis(2400),
        "held toast must sleep until fade starts: {wait:?}"
    );
    editor.set_age(2740);
    assert!(delay(&editor.frame(vec![])) <= Duration::from_millis(35));
    editor.set_age(3100);
    let empty = editor.settle();
    assert!(label(&empty, "saved").is_none());
    assert_eq!(delay(&empty), Duration::MAX);
}

#[test]
fn zero_animation_time_keeps_full_opacity_until_expiry() {
    let mut editor = Editor::new(false, 1.);
    editor.ctx.all_styles_mut(|s| s.animation_time = 0.);
    editor.session.add_toast(Kind::Warn, "warning");
    editor.set_age(1000);
    let solid = toast_frame(&editor.settle(), "warning");
    editor.set_age(2600);
    let end = editor.settle();
    assert_eq!(
        toast_frame(&end, "warning"),
        solid,
        "reduced motion is not a slow fade"
    );
    let wait = delay(&end);
    assert!(
        wait > Duration::from_millis(35) && wait < Duration::from_millis(410),
        "wait for expiry: {wait:?}"
    );
}
