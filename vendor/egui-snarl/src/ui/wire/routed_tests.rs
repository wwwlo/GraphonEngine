use super::*;

fn subway(radius: f32) -> WireStyle {
    WireStyle::Subway {
        corner_radius: radius,
    }
}

#[test]
fn subway_sharp_routes_keep_ports_and_use_only_horizontal_or_diagonal_segments() {
    let a = pos2(20.0, 40.0);
    for b in [
        pos2(350.0, 100.0),
        pos2(46.0, -180.0),
        pos2(-220.0, 40.0),
        pos2(-90.0, 180.0),
        pos2(20.0, 10.0),
        pos2(20.001, 39.999),
    ] {
        let path = routed_wire_points(subway(0.0), 40.0, a, b);
        assert_eq!(path.first(), Some(&a));
        assert_eq!(path.last(), Some(&b));
        assert!(path[1].x > a.x && path[1].y == a.y, "{path:?}");
        let before = path[path.len() - 2];
        assert!(before.x < b.x && before.y == b.y, "{path:?}");
        let mut diagonal = false;
        for pair in path.windows(2) {
            let d = pair[1] - pair[0];
            assert!(d.is_finite() && d.length_sq() > 0.0, "{path:?}");
            if d.y != 0.0 {
                diagonal = true;
                assert!((d.x.abs() - d.y.abs()).abs() < 0.0001, "{path:?}");
            }
        }
        assert!(diagonal, "{path:?}");
    }
}

#[test]
fn subway_rounds_corners_and_hit_testing_follows_the_drawn_path() {
    let a = pos2(0.0, 0.0);
    let b = pos2(220.0, 100.0);
    let style = subway(9.0);
    let path = routed_wire_points(style, 20.0, a, b);
    assert!(path.len() > routed_wire_points(subway(0.0), 20.0, a, b).len());
    assert_eq!((path[0], *path.last().unwrap()), (a, b));
    let ctx = Context::default();
    let wire = WireId::NewOutput {
        snarl_id: Id::new("route"),
        out_pin: OutPinId {
            node: NodeId(0),
            output: 0,
        },
    };
    let hit = |p, style| {
        hit_wire(
            &ctx,
            wire,
            20.0,
            false,
            false,
            a,
            b,
            p,
            0.05,
            WireSampling {
                layout_fingerprint: None,
                tolerance: 0.2,
                obstacle_margin: 3.0,
            },
            style,
            &[],
            [NodeId(0), NodeId(1)],
        )
    };
    for pair in path.windows(2) {
        assert!(hit(pair[0].lerp(pair[1], 0.5), style), "{pair:?}");
    }
    assert!(!hit(pos2(0.0, 40.0), style));
    let old_corner = routed_wire_points(subway(0.0), 20.0, a, b)[1];
    assert!(hit(old_corner, subway(0.0)));
    assert!(!hit(old_corner, style));
}

#[test]
fn routed_points_are_finite_for_coincident_pins_and_preserve_existing_styles() {
    let a = pos2(-25.0, 40.0);
    for style in [
        WireStyle::default(),
        WireStyle::Bezier3,
        WireStyle::Line,
        WireStyle::AxisAligned { corner_radius: 6.0 },
        subway(6.0),
    ] {
        for b in [a, a + vec2(0.01, 0.01), a + vec2(-400.0, 280.0)] {
            let path = routed_wire_points(style, 0.0, a, b);
            assert_eq!(path.first(), Some(&a));
            assert_eq!(path.last(), Some(&b));
            assert!(path.iter().all(|p| p.is_finite()));
        }
    }
}

#[test]
fn spline_detour_hit_matches_rendered_arcs_not_unrounded_waypoints() {
    let a = pos2(-50.0, 50.0);
    let b = pos2(150.0, 50.0);
    let obstacles = [(
        NodeId(5),
        Rect::from_min_max(pos2(0.0, 0.0), pos2(100.0, 100.0)),
    )];
    let skip = [NodeId(1), NodeId(2)];
    let way = route_wire(a, b, &obstacles, skip, 3.0).unwrap();
    let mut shapes = Vec::new();
    draw_detour(&mut shapes, &way, Stroke::new(2.0, egui::Color32::WHITE));
    let ctx = Context::default();
    let wire = WireId::NewOutput {
        snarl_id: Id::new("spline"),
        out_pin: OutPinId {
            node: NodeId(1),
            output: 0,
        },
    };
    let hit = |p| {
        hit_wire(
            &ctx,
            wire,
            20.0,
            false,
            false,
            a,
            b,
            p,
            2.0,
            WireSampling {
                layout_fingerprint: None,
                tolerance: 0.2,
                obstacle_margin: 3.0,
            },
            WireStyle::Bezier5,
            &obstacles,
            skip,
        )
    };
    for shape in shapes {
        if let Shape::QuadraticBezier(curve) = shape {
            for i in 0..=8 {
                let p = curve.sample(i as f32 / 8.0);
                assert!(hit(p), "painted spline incorrectly misses {p:?}");
            }
        }
    }
    assert!(
        !hit(way[1]),
        "unrounded corner is outside the smoothed wire"
    );
}

#[test]
fn connected_and_both_drag_previews_draw_and_hit_identical_selected_routes() {
    let a = pos2(110.0, 100.0);
    let b = pos2(340.0, 190.0);
    let snarl_id = Id::new("live routes");
    let out_pin = OutPinId {
        node: NodeId(0),
        output: 1,
    };
    let in_pin = InPinId {
        node: NodeId(1),
        input: 2,
    };
    let ids = [
        WireId::Connected {
            snarl_id,
            out_pin,
            in_pin,
        },
        WireId::NewOutput { snarl_id, out_pin },
        WireId::NewInput { snarl_id, in_pin },
    ];
    let ctx = Context::default();
    let raw = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(640.0, 400.0))),
        ..Default::default()
    };
    let mut output = ctx.run_ui(raw, |ui| {
        let sampling = WireSampling {
            layout_fingerprint: None,
            tolerance: 0.35,
            obstacle_margin: 3.0,
        };
        let mut previous = Vec::new();
        for style in [
            WireStyle::default(),
            WireStyle::AxisAligned { corner_radius: 6.0 },
            subway(6.0),
            WireStyle::default(),
        ] {
            let expected = routed_wire_points(style, 20.0, a, b);
            assert_ne!(expected, previous);
            for &wire in &ids {
                let mut shapes = Vec::new();
                draw_wire(
                    ui,
                    wire,
                    &mut shapes,
                    20.0,
                    false,
                    false,
                    a,
                    b,
                    Stroke::new(1.0, egui::Color32::WHITE),
                    sampling,
                    style,
                    &[],
                    [out_pin.node, in_pin.node],
                );
                let [Shape::Path(path)] = shapes.as_slice() else {
                    panic!("no stroke for {style:?}: {shapes:?}")
                };
                assert_eq!(
                    path.points, expected,
                    "wrong polyline after hot style change: {style:?}"
                );
                for seg in path.points.windows(2) {
                    let p = seg[0].lerp(seg[1], 0.5);
                    assert!(hit_wire(
                        ui.ctx(),
                        wire,
                        20.0,
                        false,
                        false,
                        a,
                        b,
                        p,
                        0.01,
                        sampling,
                        style,
                        &[],
                        [out_pin.node, in_pin.node]
                    ));
                }
            }
            previous = expected;
        }
    });
    output.textures_delta.clear();
}

#[test]
fn manhattan_is_orthogonal_even_for_reverse_level_and_subpixel_offsets() {
    let start = pos2(100.0, 60.0);
    for end in [pos2(0.0, 60.0), pos2(125.0, 60.3), pos2(100.0, 22.0)] {
        let route = routed_wire_points(
            WireStyle::AxisAligned { corner_radius: 0.0 },
            24.0,
            start,
            end,
        );
        assert_eq!((route[0], *route.last().unwrap()), (start, end));
        assert!(
            route
                .windows(2)
                .all(|s| s[0].x == s[1].x || s[0].y == s[1].y)
        );
        if start.y == end.y {
            assert!(route.iter().any(|pt| (pt.y - start.y).abs() >= 5.0));
        }
    }
}
