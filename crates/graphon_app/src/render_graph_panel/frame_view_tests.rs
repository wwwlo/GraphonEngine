use super::*;

fn visible(shapes: &[egui::epaint::ClippedShape], needle: &str) -> bool {
    shapes.iter().any(|s| match &s.shape {
        egui::Shape::Text(t) => {
            t.galley.job.text.contains(needle)
                && Rect::from_min_size(t.pos, t.galley.size())
                    .intersect(s.clip_rect)
                    .is_positive()
        }
        _ => false,
    })
}

#[test]
fn actual_frame_default_and_static_resource_switch_visible_at_narrow_width() {
    for floating in [false, true] {
        let ctx = egui::Context::default();
        let mut world = World::new();
        let mut session = crate::editor::test_session();
        let preview = crate::rt_preview::RtPreview::new();
        let mut seen = [false; 3];
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1280.0, 720.0))),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                let content = |ui: &mut egui::Ui| panel_ui(ui, &mut world, &mut session, &preview);
                if floating {
                    egui::Window::new("Ctrl+R")
                        .default_size([330.0, 440.0])
                        .show(ui.ctx(), content);
                } else {
                    egui::Panel::right("Ctrl+R")
                        .exact_size(315.0)
                        .show(ui, content);
                }
            });
            out.textures_delta.clear();
            seen = ["Исполнение кадра", "Схема ресурсов", "Ожидание отчёта"]
                .map(|s| visible(&out.shapes, s));
        }
        assert_eq!(
            seen, [true; 3],
            "actual frame tabs and no-report state: floating={floating}"
        );
    }
}

#[test]
fn actual_frame_uses_recorded_visits_and_opens_dynamic_subpass_at_narrow_and_default_sizes() {
    use egui::{Event, PointerButton};
    use graphon_render::render_graph::{ExecutionQueue, ExecutionSegment, StageVisit};
    for (floating, w, h) in [(false, 315.0, 720.0), (true, 1060.0, 680.0)] {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        let mut world = World::new();
        let preview = crate::rt_preview::RtPreview::new();
        let mut r = FrameReport::new(73, 1., 3);
        r.stages[1].sub_passes = vec!["actual subpass only".into()];
        r.execution.segments.push(ExecutionSegment {
            index: 0,
            queue: ExecutionQueue::Graphics,
            label: "frame test",
            visits: vec![
                StageVisit {
                    stage: 2,
                    name: "later index first",
                    sub_passes: 0..0,
                    skipped: None,
                    cpu_ms: 0.1,
                },
                StageVisit {
                    stage: 0,
                    name: "skip empty",
                    sub_passes: 0..0,
                    skipped: Some("disabled"),
                    cpu_ms: 0.01,
                },
                StageVisit {
                    stage: 1,
                    name: "earlier index second",
                    sub_passes: 0..1,
                    skipped: None,
                    cpu_ms: 0.02,
                },
            ],
        });
        session.render_graph_panel.history.observe(&r, false);
        let mut click = None;
        let mut summary = vec![];
        for frame in 0..5 {
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 720.0))),
                ..Default::default()
            };
            if frame >= 3 {
                let p = click.expect("second actual node visible before clicking");
                input.events = vec![
                    Event::PointerMoved(p),
                    Event::PointerButton {
                        pos: p,
                        button: PointerButton::Primary,
                        pressed: frame == 3,
                        modifiers: Default::default(),
                    },
                ];
            }
            let mut out = ctx.run_ui(input, |ui| {
                let draw = |ui: &mut egui::Ui| panel_ui(ui, &mut world, &mut session, &preview);
                if floating {
                    egui::Window::new("Actual")
                        .default_size([w, h])
                        .show(ui.ctx(), draw);
                } else {
                    egui::Panel::right("Actual").exact_size(w).show(ui, draw);
                }
            });
            out.textures_delta.clear();
            summary = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => {
                        let rect =
                            Rect::from_min_size(t.pos, t.galley.size()).intersect(s.clip_rect);
                        rect.is_positive()
                            .then(|| (t.galley.job.text.clone(), rect.center()))
                    }
                    _ => None,
                })
                .collect();
            if frame == 2 {
                let pos = |text: &str| {
                    summary
                        .iter()
                        .find(|(t, _)| t == text)
                        .map(|(_, pos)| *pos)
                        .unwrap_or_else(|| panic!("{text}: {summary:?}"))
                };
                let first = pos("later index first");
                let second = pos("earlier index second");
                assert!(first.y < second.y, "observed order, not stage index");
                assert!(!summary.iter().any(|(t, _)| t == "skip empty"));
                click = Some(second);
            }
        }
        assert!(
            summary
                .iter()
                .any(|(t, _)| t.contains("actual subpass only") && t.contains("GPU —")),
            "missing click details ({floating}): {summary:?}"
        );
    }
}

#[test]
fn exact_gpu_frame_pair_expires_and_cannot_cross_stream_or_scene() {
    use graphon_render::profiler_export::ResolvedProfilerGpu;
    let report = |stream, frame| {
        let mut r = FrameReport::new(frame, 1., 1);
        r.profiler_stream_id = stream;
        r.execution.scene_serial = 33;
        r.stages[0].sub_passes.push("measured".into());
        r.stages[0].sub_pass_pairs.push(Some(0));
        r
    };
    let packet = |stream, frame| ResolvedProfilerGpu {
        stream_id: stream,
        frame_index: frame,
        passes: vec![(
            graphon_render::render_graph::PassKey {
                stage: 0,
                label: "measured".into(),
                occurrence: 0,
            },
            Some(0.0),
        )]
        .into(),
    };
    let mut history = frame_capture::CaptureHistory::default();
    history.reset(33);
    history.observe(&report(2, 80), true);
    let mut next = report(2, 84);
    next.resolved_profiler_gpu = Some(packet(2, 80));
    history.observe(&next, true);
    assert_eq!(history.view(true).unwrap().0.frame_index, 80);
    assert_eq!(history.view(true).unwrap().1.unwrap().source_frame(), 80);
    assert!(history.view(false).unwrap().1.is_none());
    history.observe(&report(2, 94), true);
    assert_eq!(history.view(true).unwrap().0.frame_index, 94);
    assert!(history.view(true).unwrap().1.is_none());
    next.profiler_stream_id = 3;
    history.observe(&next, true);
    assert!(history.view(true).unwrap().1.is_none());
    history.reset(34);
    history.observe(&next, true);
    assert!(
        history.view(true).is_none(),
        "shared slot still had previous scene"
    );
}
