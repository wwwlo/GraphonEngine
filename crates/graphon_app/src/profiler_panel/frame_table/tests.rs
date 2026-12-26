use super::*;
use crate::editor::{profiler_docked_ui, profiler_float_ui, test_session, EditorSession};
use egui::{vec2, Context, Event, FullOutput, Modifiers, PointerButton, Pos2, Rect, Vec2};
use graphon_render::render_graph::{FrameReport, PassKey};
use std::cell::Cell;

thread_local! {
    static FORMATTED: Cell<usize> = const { Cell::new(0) };
}
pub(super) fn count_formatted() {
    FORMATTED.set(FORMATTED.get() + 1);
}

fn report(stream: u64, frame: u64) -> FrameReport {
    let mut r = FrameReport::new(frame, 1., 0);
    r.profiler_stream_id = stream;
    r.render_present_interval_ms = Some(6.125);
    r
}

#[test]
fn wrapped_and_resized_rows_use_source_frames_and_missing_gpu_is_not_zero() {
    let mut panel = PanelState::default();
    panel.history = ProfilerHistory::new(3);
    for stream in [7, 8] {
        for frame in [1, 2] {
            let r = report(stream, frame);
            panel.history.push(FrameSample::from_report(&r, 12., 1.));
        }
    }
    assert!(panel.history.newest_at(3).is_none());
    let keys = |h: &ProfilerHistory| {
        (0..h.len())
            .map(|i| {
                let s = h.newest_at(i).unwrap();
                (s.profiler_stream_id, s.frame_index)
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(keys(&panel.history), [(8, 2), (8, 1), (7, 2)]);
    let packet = graphon_render::profiler_export::ResolvedProfilerGpu {
        stream_id: 7,
        frame_index: 2,
        passes: vec![(
            PassKey {
                stage: 0,
                label: "forward".into(),
                occurrence: 0,
            },
            Some(0.0),
        )]
        .into(),
    };
    panel.history.attach_resolved_gpu(&packet, 4);
    assert_eq!(
        Gpu.value(panel.history.newest_at(2).unwrap()),
        "0.000",
        "real zero is measured"
    );
    assert_eq!(
        Gpu.value(panel.history.newest_at(0).unwrap()),
        "—",
        "other stream must not borrow a timing"
    );
    panel.toggle_source(7, 2);
    assert_eq!(panel.viewed_sample().unwrap().0.profiler_stream_id, 7);
    panel.history.set_capacity(2);
    panel.prune_stale_selection();
    assert!(
        panel.selected_frame.is_none(),
        "must not select stream 8's frame 2"
    );
    panel.history.set_capacity(5);
    assert_eq!(keys(&panel.history), [(8, 2), (8, 1)]);
}

struct Fixture {
    session: EditorSession,
    ctx: Context,
    float: bool,
    scale: f32,
    tick: usize,
    labels: Vec<(String, Rect)>,
}

impl Fixture {
    fn new(float: bool, scale: f32, n: usize) -> Self {
        let mut session = test_session();
        session.profiler_open = true;
        session.profiler_docked = !float;
        let p = &mut session.profiler_panel;
        p.window = 1200;
        p.history = ProfilerHistory::new(1200);
        for i in 0..n {
            p.history.push(FrameSample::from_report(
                &report(42, 10_000 + i as u64),
                7.250,
                1.750,
            ));
        }
        let ctx = Context::default();
        ctx.all_styles_mut(|s| s.animation_time = 0.);
        Self {
            session,
            ctx,
            float,
            scale,
            tick: 0,
            labels: vec![],
        }
    }
    fn render(&mut self, events: Vec<Event>) -> FullOutput {
        self.tick += 1;
        let mut input = egui::RawInput {
            events,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280., 720.))),
            time: Some(self.tick as f64 / 60.),
            ..Default::default()
        };
        input
            .viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .native_pixels_per_point = Some(self.scale);
        FORMATTED.set(0);
        let mut output = self.ctx.run_ui(input, |root| {
            egui::CentralPanel::default().show(root, |ui| {
                if self.float {
                    profiler_float_ui(ui, &mut self.session);
                } else {
                    profiler_docked_ui(ui, &mut self.session);
                }
            });
        });
        output.textures_delta.clear();
        output
    }
    fn frame(&mut self, events: Vec<Event>) {
        let full = self.render(events);
        self.labels = full
            .shapes
            .iter()
            .filter_map(|s| {
                let egui::Shape::Text(t) = &s.shape else {
                    return None;
                };
                let rect = Rect::from_min_size(t.pos, t.galley.size());
                s.clip_rect
                    .expand(0.1)
                    .contains_rect(rect)
                    .then(|| (t.galley.job.text.clone(), rect))
            })
            .collect();
    }
    fn settle(&mut self, frames: usize) {
        for _ in 0..frames {
            self.frame(vec![]);
        }
    }
    fn rect(&self, label: &str) -> Rect {
        self.labels
            .iter()
            .find(|(s, _)| s == label)
            .unwrap_or_else(|| {
                panic!(
                    "missing {label} float={} scale={} {:?}",
                    self.float, self.scale, self.labels
                )
            })
            .1
    }
    fn press(&mut self, p: Pos2, down: bool) {
        self.frame(vec![
            Event::PointerMoved(p),
            Event::PointerButton {
                pos: p,
                button: PointerButton::Primary,
                pressed: down,
                modifiers: Modifiers::NONE,
            },
        ]);
    }
    fn click(&mut self, label: &str) {
        let p = self.rect(label).center();
        self.press(p, true);
        self.press(p, false);
        self.settle(2);
    }
    fn wheel(&mut self, pos: Pos2, delta: Vec2) {
        self.frame(vec![
            Event::PointerMoved(pos),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                phase: egui::TouchPhase::Move,
                delta,
                modifiers: Modifiers::NONE,
            },
        ]);
        self.settle(12);
    }
}

#[test]
fn docked_and_floating_history_tables_scroll_both_axes_and_select_source() {
    for float in [false, true] {
        for scale in [1., 2.] {
            let mut f = Fixture::new(float, scale, 1200);
            f.settle(3);
            f.click("Таблица кадров");
            assert!(f.session.profiler_panel.show_frame_table);
            let pin = f.rect("Кадр");
            let first = f.rect("#11199");
            let before = f.rect("Δ Present");
            let pos = first.center() + vec2(120., 0.);
            let formatted = FORMATTED.get();
            assert!(
                (4..500).contains(&formatted),
                "formatted {formatted} of 16800 cells"
            );
            f.wheel(pos, vec2(-720., 0.));
            assert_eq!(f.rect("Кадр"), pin);
            assert_eq!(f.rect("#11199"), first);
            assert!(!f
                .labels
                .iter()
                .any(|(s, r)| s == "Δ Present" && *r == before));
            assert!(
                f.labels.iter().any(
                    |(s, _)| ["Present", "Ожидание", "Readback", "Поток"].contains(&s.as_str())
                ),
                "far columns not visible: {:?}",
                f.labels
            );
            f.wheel(pos, vec2(0., -540.));
            assert_eq!(f.rect("Кадр"), pin);
            assert!(!f.labels.iter().any(|(s, _)| s == "#11199"));
            let (target, rect) = f
                .labels
                .iter()
                .find(|(s, _)| s.starts_with('#'))
                .unwrap()
                .clone();
            assert_eq!(rect.left(), first.left());
            f.click(&target);
            let selected = target[1..].parse::<u64>().unwrap();
            assert_eq!(f.session.profiler_panel.selected_frame, Some(selected));
            assert_eq!(f.session.profiler_panel.selected_stream, Some(42));
            f.click("Графики");
            assert!(!f.session.profiler_panel.show_frame_table);
            assert_eq!(
                f.session
                    .profiler_panel
                    .viewed_sample()
                    .unwrap()
                    .0
                    .frame_index,
                selected
            );
            assert_eq!(f.ctx.pixels_per_point(), scale);
        }
    }
}

#[test]
fn empty_history_table_shows_capture_state_and_resumes() {
    let mut f = Fixture::new(true, 1., 0);
    f.settle(3);
    f.click("Таблица кадров");
    f.rect("История пуста: ожидание первого кадра.");
    f.session.profiler_panel.capture = false;
    f.frame(vec![]);
    f.rect("История пуста. Нажмите «Захват».");
    f.click("▶ Захват");
    f.session.profiler_panel.push_frame(&report(1, 73), 6., 1.);
    f.settle(2);
    f.rect("#73");
}

#[test]
fn live_capture_click_uses_source_under_pointer_on_press() {
    let mut f = Fixture::new(false, 1., 1200);
    f.session.profiler_panel.show_frame_table = true;
    f.settle(3);
    let pos = f.rect("#11199").center();
    f.press(pos, true);
    f.session
        .profiler_panel
        .push_frame(&report(42, 11200), 7.250, 1.750);
    f.frame(vec![Event::PointerMoved(pos)]);
    assert_eq!(f.rect("#11200").center(), pos);
    f.press(pos, false);
    f.settle(2);
    assert_eq!(f.session.profiler_panel.selected_frame, Some(11199));
}
#[test]
fn first_table_paint_needs_no_sizing_discard_and_cost_does_not_scale_with_ring() {
    let mut previous_count = None;
    for n in [300, 1200] {
        let mut f = Fixture::new(false, 1., n);
        f.settle(3); // exclude first-time creation of the surrounding dock
        f.session.profiler_panel.show_frame_table = true;
        let output = f.render(vec![]);
        assert_eq!(output.platform_output.num_completed_passes, 1);
        let count = FORMATTED.get();
        assert!((4..500).contains(&count), "formatted {count} cells");
        if let Some(old) = previous_count {
            assert_eq!(
                old, count,
                "only visible cells depend on the viewport, not ring capacity"
            );
        }
        previous_count = Some(count);
    }
}
#[test]
fn table_reveals_graph_selection_far_below_the_fold() {
    let mut f = Fixture::new(false, 2., 1200);
    f.session.profiler_panel.toggle_source(42, 10042);
    f.settle(3);
    f.click("Таблица кадров");
    f.settle(4);
    f.rect("#10042");
    assert_eq!(f.session.profiler_panel.selected_frame, Some(10042));
    assert!(FORMATTED.get() < 500);
}
// No old frame table exists. Measure the same viewport at two capacities,
// excluding input/capture generation and text-probe extraction. Not Present FPS.
#[test]
#[ignore = "isolated UI timing; run serially with --nocapture"]
fn bench_profiler_history_table_visible_cells() {
    for n in [300, 1200] {
        let mut f = Fixture::new(false, 1., n);
        f.session.profiler_panel.show_frame_table = true;
        f.settle(12);
        let mut us = vec![];
        let mut seen = 0;
        for _ in 0..160 {
            let start = std::time::Instant::now();
            let out = f.render(vec![]);
            std::hint::black_box(&out.shapes);
            us.push(start.elapsed().as_secs_f64() * 1e6);
            seen = FORMATTED.get();
        }
        us.sort_by(f64::total_cmp);
        eprintln!(
            "profiler_table rows={n} cols={} formatted={seen} us p50={:.2} p95={:.2} p99={:.2}",
            COLUMNS.len(),
            us[80],
            us[152],
            us[158]
        );
    }
}
