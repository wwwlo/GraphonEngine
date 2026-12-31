use super::*;
fn fan() -> [BusLink; 3] {
    let p = pos2(20.0, 40.0);
    [(190.0, 90.0), (250.0, 130.0), (315.0, 180.0)].map(|(x, y)| BusLink {
        source: 4,
        from: p,
        to: pos2(x, y),
    })
}

#[test]
fn fanout_uses_one_real_channel_then_independent_branches() {
    let fan = fan();
    let routes = bus_wire_paths(&fan, 24.0, 0.0);
    for (i, p) in routes.iter().enumerate() {
        assert_eq!(p[0], fan[i].from);
        assert_eq!(p.last(), Some(&fan[i].to));
        assert_eq!(
            p[1], routes[0][1],
            "the output lead must end at one common channel"
        );
        assert_eq!(p[2].x, routes[0][2].x);
        assert!(p[2].y != p[1].y);
    }
    let rev: Vec<_> = fan.iter().copied().rev().collect();
    assert_eq!(
        bus_wire_paths(&rev, 24.0, 0.0)
            .into_iter()
            .rev()
            .collect::<Vec<_>>(),
        routes
    );
}

#[test]
fn reverse_blocked_branch_and_disabled_group_preserve_links() {
    let a = pos2(20.0, 40.0);
    let links = [
        BusLink {
            source: 1,
            from: a,
            to: pos2(240.0, 140.0),
        },
        BusLink {
            source: 1,
            from: a,
            to: pos2(200.0, 115.0),
        },
        BusLink {
            source: 1,
            from: a,
            to: pos2(-80.0, 15.0),
        },
        BusLink {
            source: 1,
            from: a,
            to: a,
        },
    ];
    let obstacle = Rect::from_min_max(pos2(45.0, 70.0), pos2(175.0, 125.0));
    let paths = bus_wire_paths_with_obstacles(&links, 20.0, 3.0, &[obstacle], 2.0);
    for (p, l) in paths.iter().zip(links) {
        assert_eq!(p.first(), Some(&l.from));
        assert_eq!(p.last(), Some(&l.to));
        assert!(p.iter().all(|v| v.is_finite()));
        assert!(clear(p, &[obstacle], 1.9));
    }
    assert!(paths[2].len() > 4);
    assert_eq!(paths[3], vec![a]);
    let owner = Rect::from_min_max(pos2(20.0, 20.0), pos2(120.0, 100.0));
    let l = BusLink {
        source: 3,
        from: pos2(120.0, 46.0),
        to: pos2(20.0, 69.0),
    };
    let p = bus_wire_paths_with_obstacles(&[l], 18.0, 3.0, &[owner], 2.0)
        .pop()
        .unwrap();
    assert!(p.len() > 4 && clear(&p, &[], 0.0));
    assert!(
        p.windows(2)
            .all(|s| !segment_hits_rect(s[0], s[1], owner.shrink(0.01)))
    );
}
#[test]
fn channel_hit_ambiguous_but_branch_and_arrow_point_at_correct_port() {
    let fan = fan();
    let routes = bus_wire_paths(&fan, 24.0, 0.0);
    let hit = |pos| {
        let mut h = Nearest::new();
        for (i, p) in routes.iter().enumerate() {
            h.consider(path_distance(p, pos), 2.0, i);
        }
        h.unique()
    };
    assert_eq!(hit(routes[0][0].lerp(routes[0][1], 0.5)), None);
    for (i, p) in routes.iter().enumerate() {
        assert_eq!(hit(p[p.len() - 2].lerp(fan[i].to, 0.75)), Some(i));
    }
    let path = [
        pos2(50.0, 70.0),
        pos2(20.0, 30.0),
        pos2(20.0, 10.0),
        pos2(20.0, 10.0),
    ];
    let [a, tip, b] = wire_arrowhead(&path, 6.0).unwrap();
    assert_eq!(tip, path[3]);
    assert!(a.y > tip.y && b.y > tip.y);
    assert!(a.x > tip.x && b.x < tip.x);
    assert!(wire_arrowhead(&[tip, tip], 4.0).is_none());
}
#[test]
fn cache_identity_and_shared_ink() {
    let links = fan();
    let mut cache = BusCache::default();
    let p = cache.routes(&links, &[], [24.0, 0.0, 2.0]);
    assert!(Arc::ptr_eq(
        &p,
        &cache.routes(&links, &[], [24.0, 0.0, 2.0])
    ));
    assert!(!Arc::ptr_eq(
        &p,
        &cache.routes(&links[..2], &[], [24.0, 0.0, 2.0])
    ));
    let p2 = cache.routes(&links, &[], [24.0, 0.0, 2.0]);
    assert!(!Arc::ptr_eq(
        &p2,
        &cache.routes(
            &links,
            &[Rect::from_two_pos(pos2(0., 2.), pos2(10., 22.))],
            [24.0, 0.0, 2.0]
        )
    ));
    let mut ink = BusInk::default();
    let mut out = Vec::new();
    let stroke = egui::Stroke::new(1.0, egui::Color32::WHITE);
    for p in p.iter() {
        ink.paint(&mut out, 4, p, stroke);
    }
    let count_at = |pos| {
        out.iter()
            .filter(|s| matches!(s,egui::Shape::Path(p) if path_distance(&p.points,pos)<0.001))
            .count()
    };
    assert_eq!(
        count_at(p[0][0].lerp(p[0][1], 0.5)),
        1,
        "horizontal trunk drawn once"
    );
    assert_eq!(
        count_at(p[0][1].lerp(p[0][2], 0.5)),
        1,
        "shared vertical drawn once"
    );
}
use crate::ui::{PinInfo, SnarlPin, SnarlStyle, SnarlViewer, SnarlWidget};
use crate::{InPin, InPinId, OutPin, OutPinId, Snarl};
const SIGNAL: egui::Color32 = egui::Color32::from_rgb(246, 175, 25);
struct Viewer;
impl SnarlViewer<bool> for Viewer {
    fn title(&mut self, source: &bool) -> String {
        if *source { "Producer" } else { "Consumer" }.into()
    }
    fn inputs(&mut self, s: &bool) -> usize {
        if *s { 0 } else { 1 }
    }
    fn outputs(&mut self, s: &bool) -> usize {
        usize::from(*s)
    }
    fn show_input(
        &mut self,
        _: &InPin,
        ui: &mut egui::Ui,
        _: &mut Snarl<bool>,
    ) -> impl SnarlPin + 'static {
        ui.label("input");
        PinInfo::circle().with_wire_color(egui::Color32::GREEN)
    }
    fn show_output(
        &mut self,
        _: &OutPin,
        ui: &mut egui::Ui,
        _: &mut Snarl<bool>,
    ) -> impl SnarlPin + 'static {
        ui.label("output");
        PinInfo::circle()
            .with_wire_color(SIGNAL)
            .with_wire_width_scale(2.0)
    }
    fn current_transform(&mut self, t: &mut egui::emath::TSTransform, _: &mut Snarl<bool>) {
        *t = egui::emath::TSTransform::IDENTITY;
    }
}
#[test]
fn canvas_draws_one_bus_with_typed_arrows_and_disconnects_only_unique_branch() {
    let mut graph = Snarl::new();
    let source = graph.insert_node(pos2(50., 80.), true);
    let left = graph.insert_node(pos2(470., 235.), false);
    let right = graph.insert_node(pos2(640., 410.), false);
    let out = OutPinId {
        node: source,
        output: 0,
    };
    for n in [left, right] {
        graph.connect(out, InPinId { node: n, input: 0 });
    }
    let ctx = egui::Context::default();
    let id = egui::Id::new("canvas-bus-qa");
    let mut time = 0.0;
    let mut frame =
        |graph: &mut Snarl<bool>, typed: bool, arrows: bool, events: Vec<egui::Event>| {
            time += 1.0 / 60.0;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900., 620.))),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let style = SnarlStyle {
                        wire_style: Some(WireStyle::Bus { corner_radius: 0.0 }),
                        wire_arrows: Some(arrows),
                        wire_typed: Some(typed),
                        wire_width: Some(2.0),
                        ..Default::default()
                    };
                    SnarlWidget::new()
                        .id(id)
                        .style(style)
                        .show(graph, &mut Viewer, ui);
                },
            );
            output.textures_delta.clear();
            fn paths(s: &egui::Shape, v: &mut Vec<Vec<Pos2>>) {
                match s {
                    egui::Shape::Vec(shapes) => {
                        for s in shapes {
                            paths(s, v)
                        }
                    }
                    egui::Shape::Path(p)
                        if p.stroke.color == egui::epaint::ColorMode::Solid(SIGNAL)
                            && (p.stroke.width - 4.0).abs() < 0.1 =>
                    {
                        v.push(p.points.clone())
                    }
                    _ => {}
                }
            }
            let mut geometry = Vec::new();
            for shape in output.shapes {
                paths(&shape.shape, &mut geometry);
            }
            (
                geometry,
                ctx.data(|d| d.get_temp::<(u64, OutPinId, InPinId)>(id.with("ge_hovered_wire")))
                    .map(|(_, a, b)| (a, b)),
            )
        };
    for _ in 0..4 {
        frame(&mut graph, true, true, vec![]);
    }
    let (routes, _) = frame(&mut graph, true, false, vec![]);
    let (with_arrows, _) = frame(&mut graph, true, true, vec![]);
    assert_eq!(
        with_arrows.len(),
        routes.len() + 2,
        "one actual arrow per connected input: {routes:?}"
    );
    assert!(
        frame(&mut graph, false, true, vec![]).0.is_empty(),
        "disabled typed mode must remove typed color and thickness together"
    );
    let mut horizontals: Vec<_> = routes
        .iter()
        .flat_map(|p| p.windows(2))
        .filter(|ab| (ab[0].y - ab[1].y).abs() < 0.01 && ab[0].distance(ab[1]) > 20.0)
        .collect();
    horizontals.sort_by(|a, b| a[0].y.total_cmp(&b[0].y));
    assert!(horizontals.len() >= 3, "{routes:?}");
    let branch = horizontals.last().unwrap()[0].lerp(horizontals.last().unwrap()[1], 0.5);
    let shared = horizontals[0][0].lerp(horizontals[0][1], 0.5);
    let click = |pos| {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Secondary,
                pressed: true,
                modifiers: Default::default(),
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Secondary,
                pressed: false,
                modifiers: Default::default(),
            },
        ]
    };
    frame(
        &mut graph,
        true,
        true,
        vec![egui::Event::PointerMoved(shared)],
    );
    assert!(frame(&mut graph, true, true, click(shared)).1.is_none());
    assert_eq!(graph.wires().count(), 2);
    frame(
        &mut graph,
        true,
        true,
        vec![egui::Event::PointerMoved(branch)],
    );
    let target = InPinId {
        node: right,
        input: 0,
    };
    assert_eq!(frame(&mut graph, true, true, vec![]).1, Some((out, target)));
    frame(&mut graph, true, true, click(branch));
    assert_eq!(
        graph.wires().collect::<Vec<_>>(),
        vec![(
            out,
            InPinId {
                node: left,
                input: 0
            }
        )]
    );
    // Test-only evidence from actual Snarl draw output. Never writes from the editor.
    if let Some(path) = std::env::var_os("GRAPHON_WIRE_QA_CSV") {
        let mut csv = String::from("style,stroke,point,x,y\n");
        for (s, p) in with_arrows.iter().enumerate() {
            for (i, v) in p.iter().enumerate() {
                csv.push_str(&format!("Bus,{s},{i},{},{}\n", v.x, v.y));
            }
        }
        std::fs::write(path, csv).unwrap();
    }
}
