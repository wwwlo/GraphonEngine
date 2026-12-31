use super::*;
use egui::{pos2, vec2};

fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_min_size(pos2(x, y), vec2(w, h))
}

fn assert_route(a: Pos2, b: Pos2, obstacles: &[Rect]) -> Vec<Pos2> {
    let path = organic_wire_points(32.0, a, b, obstacles, 4.0);
    assert_eq!(path.first(), Some(&a));
    assert_eq!(path.last(), Some(&b));
    for seg in path.windows(2) {
        for &r in obstacles {
            // Independent oracle, samples every quarter graph point including the vertices.
            let n = (seg[0].distance(seg[1]) * 4.0).ceil().max(1.0) as u32;
            for k in 0..=n {
                let p = seg[0].lerp(seg[1], k as f32 / n as f32);
                assert!(
                    !r.expand(3.99).contains(p),
                    "painted through {r:?} at {p:?}"
                );
            }
        }
    }
    path
}

#[test]
fn continuous_rounded_route_avoids_expanded_blocker_not_just_chord() {
    let r = rect(95., -25., 34., 64.);
    let p = assert_route(pos2(0., 0.), pos2(230., 0.), &[r]);
    assert!(
        p.len() >= 8,
        "expected curved transitions, not a sharp detour"
    );
    // Intersect a free curve away from the straight endpoint chord.
    let a = pos2(0., 0.);
    let b = pos2(120., 130.);
    let direct = organic_wire_points(32., a, b, &[], 4.);
    let p = direct[direct.len() / 4];
    assert_route(a, b, &[rect(p.x - 3., p.y - 3., 6., 6.)]);
}

#[test]
fn reverse_staggered_obstacles_and_stable_order() {
    let r = [
        rect(20., -50., 31., 115.),
        rect(62., 35., 36., 85.),
        rect(122., -25., 54., 77.),
    ];
    let a = pos2(225., 25.);
    let b = pos2(-65., 66.);
    let path = assert_route(a, b, &r);
    let mut reversed = r;
    reversed.reverse();
    assert_eq!(path, assert_route(a, b, &reversed));
}

#[test]
fn invalid_or_embedded_endpoint_does_not_claim_clear_route() {
    let r = rect(-20., -20., 40., 40.);
    assert!(organic_wire_points(30., Pos2::ZERO, pos2(100., 50.), &[r], 4.).is_empty());
    assert!(organic_wire_points(30., pos2(f32::NAN, 0.), Pos2::ZERO, &[], 4.).is_empty());
    assert_eq!(
        organic_wire_points(30., Pos2::ZERO, Pos2::ZERO, &[], 4.),
        [Pos2::ZERO]
    );
}

#[test]
fn connected_and_drag_organic_paths_match_picking_and_invalidate_when_only_a_node_moves() {
    use crate::ui::wire::{WireId, WireSampling, WireStyle, draw_wire, hit_wire};
    use crate::{InPinId, NodeId, OutPinId};
    use egui::{Color32, Context, Id, Shape, Stroke};
    let (a, b) = (pos2(40., 120.), pos2(300., 120.));
    let out_pin = OutPinId {
        node: NodeId(1),
        output: 0,
    };
    let in_pin = InPinId {
        node: NodeId(2),
        input: 0,
    };
    let snarl_id = Id::new("organic parity");
    let ctx = Context::default();
    let raw = egui::RawInput {
        screen_rect: Some(rect(0., 0., 600., 400.)),
        ..Default::default()
    };
    let mut res = ctx.run_ui(raw, |ui| {
        for wire in [
            WireId::Connected {
                snarl_id,
                out_pin,
                in_pin,
            },
            WireId::NewOutput { snarl_id, out_pin },
            WireId::NewInput { snarl_id, in_pin },
        ] {
            let mut last = Vec::new();
            for blocker in [rect(99., 80., 94., 85.), rect(99., 220., 94., 85.)] {
                let obs = [
                    (out_pin.node, Rect::from_center_size(a, vec2(16., 32.))),
                    (in_pin.node, Rect::from_center_size(b, vec2(16., 32.))),
                    (NodeId(3), blocker),
                ];
                let skip = [out_pin.node, in_pin.node];
                let s = WireSampling {
                    layout_fingerprint: None,
                    tolerance: 0.35,
                    obstacle_margin: 4.,
                };
                let mut shapes = Vec::new();
                draw_wire(
                    ui,
                    wire,
                    &mut shapes,
                    32.,
                    false,
                    false,
                    a,
                    b,
                    Stroke::new(4., Color32::WHITE),
                    s,
                    WireStyle::Organic,
                    &obs,
                    skip,
                );
                let [Shape::Path(path)] = shapes.as_slice() else {
                    panic!("missing organic wire")
                };
                assert_eq!(path.points, organic_wire_points(32., a, b, &[blocker], 4.));
                assert_ne!(
                    last, path.points,
                    "moving blocker should invalidate the cached route"
                );
                let hit = |p| {
                    hit_wire(
                        ui.ctx(),
                        wire,
                        32.,
                        false,
                        false,
                        a,
                        b,
                        p,
                        0.02,
                        s,
                        WireStyle::Organic,
                        &obs,
                        skip,
                    )
                };
                for seg in path.points.windows(2) {
                    assert!(hit(seg[0].lerp(seg[1], 0.5)));
                }
                if blocker.contains(a.lerp(b, 0.5)) {
                    assert!(!hit(a.lerp(b, 0.5)));
                }
                last.clone_from(&path.points);
            }
        }
    });
    res.textures_delta.clear();
}

#[test]
fn corner_contact_is_not_a_license_to_draw_diagonally_through_a_node() {
    let r = rect(0., 0., 10., 10.);
    assert!(cuts(pos2(-5., -5.), pos2(15., 15.), r));
    assert!(!cuts(pos2(-5., 0.), pos2(15., 0.), r));
    assert!(!cuts(pos2(-5., 5.), pos2(5., -5.), r));
}

#[test]
fn over_search_budget_still_validates_every_rectangle() {
    let obstacles: Vec<_> = (0..60)
        .map(|i| rect(i as f32 * 15., -15., 10., 30.))
        .collect();
    assert_route(pos2(-100., 0.), pos2(1000., 0.), &obstacles);
}

#[test]
fn own_node_loop_only_penetrates_the_owner_at_its_two_port_leads() {
    let owner = rect(70., 40., 200., 150.);
    let from = pos2(owner.right() - 2., 100.);
    let to = pos2(owner.left() + 2., 115.);
    let obs = [rect(104., 192., 75., 40.)];
    let path = organic_feedback_points(32., from, to, owner, &obs, 4.);
    assert_eq!(path.first(), Some(&from));
    assert_eq!(path.last(), Some(&to));
    assert!(path.len() > 6);
    assert!(path.windows(2).skip(1).take(path.len() - 3).all(|s| !cuts(
        s[0],
        s[1],
        owner.expand(4.)
    )));
    assert!(
        path.windows(2)
            .all(|s| !cuts(s[0], s[1], obs[0].expand(4.)))
    );
}

#[test]
fn infeasible_connection_remains_visible_and_pickable_using_the_same_fallback() {
    use crate::ui::wire::{WireId, WireSampling, WireStyle, draw_wire, hit_wire};
    use crate::{InPinId, NodeId, OutPinId};
    use egui::{Color32, Context, Id, Shape, Stroke};
    let (a, b) = (pos2(45., 85.), pos2(282., 155.));
    let out_pin = OutPinId {
        node: NodeId(1),
        output: 0,
    };
    let in_pin = InPinId {
        node: NodeId(2),
        input: 0,
    };
    let wire = WireId::Connected {
        snarl_id: Id::new("infeasible"),
        out_pin,
        in_pin,
    };
    let ctx = Context::default();
    let raw = egui::RawInput {
        screen_rect: Some(rect(0., 0., 600., 400.)),
        ..Default::default()
    };
    let obs = [(NodeId(3), rect(35., 75., 500., 150.))];
    let skip = [out_pin.node, in_pin.node];
    let mut res = ctx.run_ui(raw, |ui| {
        let s = WireSampling {
            layout_fingerprint: None,
            tolerance: 0.35,
            obstacle_margin: 4.,
        };
        let mut shapes = Vec::new();
        draw_wire(
            ui,
            wire,
            &mut shapes,
            32.,
            false,
            false,
            a,
            b,
            Stroke::new(4., Color32::WHITE),
            s,
            WireStyle::Organic,
            &obs,
            skip,
        );
        let [Shape::Path(path)] = shapes.as_slice() else {
            panic!("missing visible fallback")
        };
        for seg in path.points.windows(2) {
            assert!(hit_wire(
                ui.ctx(),
                wire,
                32.,
                false,
                false,
                a,
                b,
                seg[0].lerp(seg[1], 0.5),
                0.02,
                s,
                WireStyle::Organic,
                &obs,
                skip
            ));
        }
    });
    res.textures_delta.clear();
}
