use super::*;
use crate::editor_settings::WireRoutingStyle;
use egui::{Pos2, Shape};

fn distance(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let t = ((p - a).dot(ab) / ab.length_sq().max(f32::EPSILON)).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

fn find_wire(shape: &Shape) -> Option<&[Pos2]> {
    match shape {
        Shape::Vec(group) => group.iter().find_map(find_wire),
        Shape::Path(p)
            if !p.closed
                && p.points.len() > 2
                && p.points.first()?.distance(*p.points.last()?) > 150.0 =>
        {
            Some(&p.points)
        }
        _ => None,
    }
}

#[test]
fn wire_routing_double_click_hits_painted_route_not_chord() {
    // Both endpoints are reroute pins: they must inherit the active style too.
    for routing in [
        WireRoutingStyle::Spline,
        WireRoutingStyle::Manhattan,
        WireRoutingStyle::Subway,
        WireRoutingStyle::Organic,
        WireRoutingStyle::Bus,
    ] {
        let ctx = egui::Context::default();
        let mut world = World::new();
        let mut session = crate::editor::test_session();
        for (id, x, y) in [(1, 80., 90.), (2, 650., 340.)] {
            session.shader_panel.snarl.insert_node(
                egui::pos2(x, y),
                SgNode::new(id, [x, y], SgNodeKind::Reroute),
            );
        }
        let nodes: Vec<_> = session
            .shader_panel
            .snarl
            .node_ids()
            .map(|(id, _)| id)
            .collect();
        session.shader_panel.snarl.connect(
            OutPinId {
                node: nodes[0],
                output: 0,
            },
            InPinId {
                node: nodes[1],
                input: 0,
            },
        );
        // Put a real (disconnected) node across the chord: Organic must keep a
        // clickable detour in the live pane, not only in the geometry helper.
        let blocker = routing == WireRoutingStyle::Organic;
        if blocker {
            let at = egui::pos2(350.0, 192.0);
            session.shader_panel.snarl.insert_node(
                at, SgNode::new(3, [at.x, at.y], SgNodeKind::Add),
            );
        }
        let mut time = 0.0;
        let mut frame = |events: Vec<egui::Event>, routing, session: &mut EditorSession| {
            time += 1.0 / 60.0;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    Pos2::ZERO,
                    egui::vec2(1280.0, 720.0),
                )),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut changed = false;
            let mut full = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    snarl_ui(
                        ui,
                        &mut world,
                        &mut session.shader_panel,
                        &mut session.browser,
                        &Default::default(),
                        &mut changed,
                        None,
                        crate::editor_settings::WirePresentation { routing, ..Default::default() },
                    );
                });
            });
            full.textures_delta.clear();
            (full, changed)
        };
        let click = |p| {
            vec![
                egui::Event::PointerMoved(p),
                egui::Event::PointerButton {
                    pos: p,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
                egui::Event::PointerButton {
                    pos: p,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                },
            ]
        };

        let before = session.shader_panel.model().to_gsg_string().unwrap();
        for _ in 0..4 {
            frame(Vec::new(), WireRoutingStyle::Spline, &mut session);
        }
        let (f, changed) = frame(Vec::new(), routing, &mut session);
        assert!(!changed);
        assert_eq!(
            session.shader_panel.model().to_gsg_string().unwrap(),
            before
        );
        let points = f
            .shapes
            .iter()
            .find_map(|s| find_wire(&s.shape))
            .expect("visible connected wire");
        // A Reroute-Reroute edge must not silently fall back to the spline.
        let long: Vec<_> = points
            .windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .filter(|v| v.length() > 15.0)
            .collect();
        match routing {
            WireRoutingStyle::Spline | WireRoutingStyle::Organic => {
                assert!(points.windows(2).any(|s| {
                    let v = (s[1] - s[0]).abs();
                    v.x > 0.1 && v.y > 0.1 && (v.x - v.y).abs() > 0.1
                }));
            }
            WireRoutingStyle::Manhattan | WireRoutingStyle::Bus => {
                assert!(long.iter().any(|v| v.x > 15.0));
                assert!(long.iter().any(|v| v.y > 15.0));
                assert!(long.iter().all(|v| v.x.min(v.y) < 0.1));
            }
            WireRoutingStyle::Subway => {
                assert!(long.iter().any(|v| (v.x - v.y).abs() < 0.1));
                assert!(long
                    .iter()
                    .all(|v| v.x.min(v.y) < 0.1 || (v.x - v.y).abs() < 0.1));
            }
        }
        let (a, b) = (points[0], *points.last().unwrap());
        // Find an interior point ON the chord but away from the actual route.
        let miss = (2..=8)
            .map(|i| a.lerp(b, i as f32 * 0.1))
            .max_by(|p, q| {
                let dist = |p| {
                    points
                        .windows(2)
                        .map(|v| distance(p, v[0], v[1]))
                        .fold(f32::INFINITY, f32::min)
                };
                dist(*p).total_cmp(&dist(*q))
            })
            .unwrap();
        assert!(
            points.windows(2).all(|v| distance(miss, v[0], v[1]) > 4.),
            "{routing:?}: invalid miss fixture"
        );
        frame(click(miss), routing, &mut session);
        frame(click(miss), routing, &mut session);
        assert_eq!(
            session.shader_panel.snarl.wires().count(),
            1,
            "{routing:?}: picked empty chord"
        );
        // Blank double-click may recenter the view; sample the *current* painted wire.
        let mut fresh = None;
        for _ in 0..45 {
            fresh = Some(frame(Vec::new(), routing, &mut session).0);
        }
        let f = fresh.unwrap();
        let points = f
            .shapes
            .iter()
            .find_map(|s| find_wire(&s.shape))
            .expect("visible wire after camera recenter");
        let (a, b) = (points[0], *points.last().unwrap());
        let target = points
            .windows(2)
            .map(|v| v[0].lerp(v[1], 0.5))
            .max_by(|p, q| distance(*p, a, b).total_cmp(&distance(*q, a, b)))
            .unwrap();
        assert!(
            distance(target, a, b) > 4.,
            "{routing:?}: route needs an off-chord witness"
        );
        frame(
            vec![egui::Event::PointerMoved(target)],
            routing,
            &mut session,
        );
        frame(click(target), routing, &mut session);
        let (_, changed) = frame(click(target), routing, &mut session);
        assert!(changed, "{routing:?}: painted wire missed at {target:?}");
        assert_eq!(session.shader_panel.snarl.wires().count(), 2);
        assert_eq!(session.shader_panel.snarl.nodes().count(), 3 + usize::from(blocker));
    }
}
