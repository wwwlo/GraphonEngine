//! Directed links shared by state transitions and the read-only region topology.
//! Labels, arrowheads and picking follow the very polyline submitted to egui.
use egui::{pos2, Painter, Pos2, Rect, Shape, Stroke};
use egui_snarl::ui::{
    bus_wire_paths_with_obstacles, organic_wire_points, routed_wire_points, wire_arrowhead,
    BusLink, WireStyle,
};

/// Stable source key, actual screen bounds and lane within an unordered node pair.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct DirectedLink {
    pub source: u64,
    pub from: Rect,
    pub to: Rect,
    pub lane: usize,
    pub count: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Basis {
    vertical: bool,
    reverse: bool,
}

impl Basis {
    fn for_nodes(from: Rect, to: Rect) -> Self {
        let d = to.center() - from.center();
        let vertical = d.y.abs() * from.width() > d.x.abs() * from.height();
        Self {
            vertical,
            reverse: if vertical { d.y < 0. } else { d.x < 0. },
        }
    }
    fn project(self, p: Pos2) -> Pos2 {
        let p = if self.vertical { pos2(p.y, p.x) } else { p };
        pos2(if self.reverse { -p.x } else { p.x }, p.y)
    }
    fn restore(self, p: Pos2) -> Pos2 {
        let p = pos2(if self.reverse { -p.x } else { p.x }, p.y);
        if self.vertical {
            pos2(p.y, p.x)
        } else {
            p
        }
    }
    fn rect(self, r: Rect) -> Rect {
        Rect::from_two_pos(self.project(r.min), self.project(r.max))
    }
}

pub(crate) struct DirectedWire(Vec<Pos2>, Option<Pos2>);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum WireHit {
    Miss,
    Ambiguous,
    Unique(usize),
}

#[derive(Clone)]
struct RouteCache {
    style: WireStyle,
    zoom: f32,
    links: Vec<DirectedLink>,
    nodes: Vec<Rect>,
    paths: std::sync::Arc<Vec<DirectedWire>>,
}

impl DirectedWire {
    /// The nontrivial layouts depend on topology, bounds and zoom, never on hover or
    /// simulation state. Share the immutable result across paints without copying paths.
    pub(crate) fn for_canvas(
        ui: &egui::Ui,
        key: &'static str,
        style: WireStyle,
        links: &[DirectedLink],
        nodes: &[Rect],
        zoom: f32,
    ) -> std::sync::Arc<Vec<Self>> {
        let id = ui.make_persistent_id(key);
        if !matches!(style, WireStyle::Organic | WireStyle::Bus { .. }) {
            return std::sync::Arc::new(Self::batch(style, links, nodes, zoom));
        }
        let cached = ui
            .ctx()
            .data(|d| d.get_temp::<std::sync::Arc<RouteCache>>(id));
        if let Some(old) = cached {
            if old.style == style && old.zoom == zoom && old.links == links && old.nodes == nodes {
                return old.paths.clone();
            }
        }
        let paths = std::sync::Arc::new(Self::batch(style, links, nodes, zoom));
        let cache = RouteCache {
            style,
            zoom,
            links: links.to_vec(),
            nodes: nodes.to_vec(),
            paths: paths.clone(),
        };
        ui.ctx()
            .data_mut(|d| d.insert_temp(id, std::sync::Arc::new(cache)));
        paths
    }

    /// Batch compatible fan-outs in their pin-local basis. Parallel transitions and
    /// return links retain their lane; they are selectable independently of the bus.
    pub(crate) fn batch(
        style: WireStyle,
        links: &[DirectedLink],
        nodes: &[Rect],
        zoom: f32,
    ) -> Vec<Self> {
        if !matches!(style, WireStyle::Organic | WireStyle::Bus { .. }) {
            return links
                .iter()
                .map(|l| Self::between(style, l.from, l.to, l.lane, l.count, zoom))
                .collect();
        }
        let scale = zoom.max(0.01);
        let mut routes: Vec<Self> = (0..links.len()).map(|_| Self(Vec::new(), None)).collect();
        for vertical in [false, true] {
            for reverse in [false, true] {
                let basis = Basis { vertical, reverse };
                let members: Vec<_> = links
                    .iter()
                    .enumerate()
                    .filter(|(_, l)| l.from != l.to && Basis::for_nodes(l.from, l.to) == basis)
                    .collect();
                if members.is_empty() {
                    continue;
                }
                let rects: Vec<_> = nodes.iter().map(|&r| basis.rect(r)).collect();
                let mut buses = Vec::new();
                let mut indices = Vec::new();
                for (i, l) in members {
                    let a = basis.rect(l.from);
                    let b = basis.rect(l.to);
                    let count = l.count.max(1);
                    let gap = (a.height().min(b.height()) * 0.8 / count as f32).min(20. * scale);
                    let offset = egui::vec2(0., (l.lane as f32 - (count - 1) as f32 * 0.5) * gap);
                    let from = a.right_center() + offset;
                    let to = b.left_center() + offset;
                    if matches!(style, WireStyle::Bus { .. }) && count == 1 {
                        buses.push(BusLink {
                            source: l.source,
                            from,
                            to,
                        });
                        indices.push(i);
                        continue;
                    }
                    let mut points = match style {
                        WireStyle::Organic => {
                            let blockers: Vec<_> = rects
                                .iter()
                                .copied()
                                .filter(|r| *r != a && *r != b)
                                .collect();
                            organic_wire_points(22. * scale, from, to, &blockers, 5. * scale)
                        }
                        WireStyle::Bus { corner_radius } => routed_wire_points(
                            WireStyle::AxisAligned {
                                corner_radius: corner_radius * scale,
                            },
                            22. * scale,
                            from,
                            to,
                        ),
                        _ => unreachable!(),
                    };
                    if points.is_empty() {
                        points = routed_wire_points(WireStyle::Bezier5, 22. * scale, from, to);
                    }
                    routes[i] = Self(points.into_iter().map(|p| basis.restore(p)).collect(), None);
                }
                if let WireStyle::Bus { corner_radius } = style {
                    let paths = bus_wire_paths_with_obstacles(
                        &buses,
                        22. * scale,
                        corner_radius * scale,
                        &rects,
                        5. * scale,
                    );
                    for ((i, link), mut points) in indices.into_iter().zip(buses).zip(paths) {
                        if points.is_empty() {
                            points = routed_wire_points(
                                WireStyle::AxisAligned {
                                    corner_radius: corner_radius * scale,
                                },
                                22. * scale,
                                link.from,
                                link.to,
                            );
                        }
                        // Place the label on the destination branch, not on the shared trunk.
                        let label = points.last().and_then(|&tip| {
                            points
                                .iter()
                                .rev()
                                .skip(1)
                                .find(|p| p.distance(tip) > 0.1)
                                .map(|p| basis.restore(tip.lerp(*p, 0.5)))
                        });
                        routes[i] = Self(
                            points.into_iter().map(|p| basis.restore(p)).collect(),
                            label,
                        );
                    }
                }
            }
        }
        for (i, l) in links.iter().enumerate().filter(|(_, l)| l.from == l.to) {
            let loop_style = match style {
                WireStyle::Organic => WireStyle::Bezier5,
                WireStyle::Bus { corner_radius } => WireStyle::AxisAligned {
                    corner_radius: corner_radius * scale,
                },
                _ => unreachable!(),
            };
            // If the default right-side loop is crowded, try the other faces first.
            for (j, basis) in [
                Basis {
                    vertical: false,
                    reverse: false,
                },
                Basis {
                    vertical: true,
                    reverse: false,
                },
                Basis {
                    vertical: false,
                    reverse: true,
                },
                Basis {
                    vertical: true,
                    reverse: true,
                },
            ]
            .into_iter()
            .enumerate()
            {
                let mut path = Self::self_loop(loop_style, basis.rect(l.from), l.lane, scale);
                for p in &mut path.0 {
                    *p = basis.restore(*p);
                }
                let blocked = nodes.iter().any(|&r| {
                    r != l.from
                        && path.0.windows(2).any(|w| {
                            let r = r.expand(5. * scale);
                            let d = w[1] - w[0];
                            r.contains(w[0])
                                || r.contains(w[1])
                                || (d.length_sq() > 0.
                                    && r.intersects(Rect::from_two_pos(w[0], w[1]))
                                    && r.intersects_ray(w[0], d.normalized())
                                    && r.intersects_ray(w[1], -d.normalized()))
                        })
                });
                if !blocked {
                    routes[i] = path;
                    break;
                }
                if j == 0 {
                    routes[i] = path;
                }
            }
        }
        routes
    }

    /// Index is shared by BOTH directions in the unordered pair, so returning
    /// links cannot obscure their outbound counterparts.
    pub(crate) fn between(
        style: WireStyle,
        from: Rect,
        to: Rect,
        index: usize,
        count: usize,
        zoom: f32,
    ) -> Self {
        let scale = zoom.max(0.01);
        let style = match style {
            WireStyle::Subway { corner_radius } => WireStyle::Subway {
                corner_radius: corner_radius * scale,
            },
            WireStyle::AxisAligned { corner_radius } => WireStyle::AxisAligned {
                corner_radius: corner_radius * scale,
            },
            s => s,
        };
        if from == to {
            return Self::self_loop(style, from, index, scale);
        }
        let d = to.center() - from.center();
        let vertical = d.y.abs() * from.width() > d.x.abs() * from.height();
        let swap = |p: Pos2| if vertical { pos2(p.y, p.x) } else { p };
        let project = |r: Rect| Rect::from_two_pos(swap(r.min), swap(r.max));
        let (a, b) = (project(from), project(to));
        let reverse = a.center().x > b.center().x;
        let (left, right) = if reverse { (b, a) } else { (a, b) };
        let count = count.max(1);
        let gap = (left.height().min(right.height()) * 0.8 / count as f32).min(20. * scale);
        let offset = (index as f32 - (count - 1) as f32 * 0.5) * gap;
        let start = left.right_center() + egui::vec2(0., offset);
        let end = right.left_center() + egui::vec2(0., offset);
        let mut points = routed_wire_points(style, 22. * scale, start, end);
        if reverse {
            points.reverse();
        }
        if vertical {
            for p in &mut points {
                *p = swap(*p);
            }
        }
        Self(points, None)
    }

    fn self_loop(style: WireStyle, node: Rect, index: usize, scale: f32) -> Self {
        let h = node.height() * 0.32;
        let start = node.right_center() - egui::vec2(0., h);
        let end = node.right_center() + egui::vec2(0., h);
        let reach = (24. + 12. * index as f32) * scale;
        if matches!(style, WireStyle::Bezier3 | WireStyle::Bezier5) {
            let arm = egui::vec2(reach * (4. / 3.), 0.);
            let curve = egui::epaint::CubicBezierShape::from_points_stroke(
                [start, start + arm, end + arm, end],
                false,
                egui::Color32::TRANSPARENT,
                Stroke::NONE,
            );
            return Self(curve.flatten(Some(0.3)), None);
        }
        // Unfold the returning arm into the usual left-to-right pin convention.
        // Fold at the symmetry plane, keeping the bend even if no sample lands on it.
        let wall = start.x + reach;
        let unfolded = routed_wire_points(style, 8. * scale, start, pos2(wall + reach, end.y));
        let mut points = vec![start];
        for w in unfolded.windows(2) {
            if w[0].x < wall && w[1].x > wall {
                let t = (wall - w[0].x) / (w[1].x - w[0].x);
                points.push(w[0].lerp(w[1], t));
            }
            points.push(pos2(wall - (w[1].x - wall).abs(), w[1].y));
        }
        Self(points, None)
    }

    pub(crate) fn distance(&self, p: Pos2) -> f32 {
        self.0
            .windows(2)
            .map(|w| {
                let d = w[1] - w[0];
                let t = if d.length_sq() > 0. {
                    ((p - w[0]).dot(d) / d.length_sq()).clamp(0., 1.)
                } else {
                    0.
                };
                p.distance(w[0] + d * t)
            })
            .fold(f32::INFINITY, f32::min)
    }

    /// A shared trunk (or geometric overlap) does not identify a unique edge.
    /// Rank both nearest candidates, independent of their enumeration order.
    pub(crate) fn pick(paths: &[Self], p: Pos2, threshold: f32) -> WireHit {
        let mut nearest = f32::INFINITY;
        let mut second = f32::INFINITY;
        let mut index = None;
        for (i, route) in paths.iter().enumerate() {
            let d = route.distance(p);
            if !d.is_finite() || d > threshold {
                continue;
            }
            if d < nearest {
                second = nearest;
                nearest = d;
                index = Some(i);
            } else if d < second {
                second = d;
            }
        }
        match index {
            None => WireHit::Miss,
            Some(_) if second - nearest <= 0.01 => WireHit::Ambiguous,
            Some(i) => WireHit::Unique(i),
        }
    }

    pub(crate) fn midpoint(&self) -> Pos2 {
        if let Some(label) = self.1 {
            return label;
        }
        let mut left = self.0.windows(2).map(|w| w[0].distance(w[1])).sum::<f32>() * 0.5;
        for w in self.0.windows(2) {
            let len = w[0].distance(w[1]);
            if left <= len && len > 0. {
                return w[0].lerp(w[1], left / len);
            }
            left -= len;
        }
        self.0.last().copied().unwrap_or(Pos2::ZERO)
    }

    pub(crate) fn paint(&self, painter: &Painter, stroke: Stroke, head: f32) {
        if let Some([a, tip, b]) = wire_arrowhead(&self.0, head) {
            painter.line_segment([a, tip], stroke);
            painter.line_segment([tip, b], stroke);
        }
        painter.add(Shape::line(self.0.clone(), stroke));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor_settings::WireRoutingStyle::{Manhattan, Spline, Subway};

    fn node(x: f32, y: f32) -> Rect {
        Rect::from_center_size(pos2(x, y), egui::vec2(80., 36.))
    }

    #[test]
    fn wire_routing_organic_detours_for_horizontal_vertical_and_returning_edges() {
        for (x, y) in [(1., 0.), (0., 1.), (-1., 0.), (0., -1.)] {
            let a = node(0., 0.);
            let blocker = node(x * 150., y * 150.);
            let b = node(x * 300., y * 300.);
            let links = [DirectedLink {
                source: 1,
                from: a,
                to: b,
                lane: 0,
                count: 1,
            }];
            let paths = DirectedWire::batch(WireStyle::Organic, &links, &[a, b, blocker], 1.);
            assert!(paths[0].distance(blocker.center()) > 17.);
            assert!(paths[0].distance(paths[0].midpoint()) < 0.01);
            assert!(paths[0].0.first().unwrap().distance(a.center()) < 50.);
            assert!(paths[0].0.last().unwrap().distance(b.center()) < 50.);
        }
    }

    #[test]
    fn wire_routing_bus_labels_and_hits_stay_on_separate_branches() {
        let a = node(0., 0.);
        let b = node(360., -45.);
        let c = node(360., 45.);
        let links = [
            DirectedLink {
                source: 7,
                from: a,
                to: b,
                lane: 0,
                count: 1,
            },
            DirectedLink {
                source: 7,
                from: a,
                to: c,
                lane: 0,
                count: 1,
            },
        ];
        let paths =
            DirectedWire::batch(WireStyle::Bus { corner_radius: 6. }, &links, &[a, b, c], 1.);
        assert_eq!(paths[0].0[0], paths[1].0[0]);
        // The channel begins with a real common horizontal run, not just a shared pin.
        let trunk = a.right_center() + egui::vec2(12., 0.);
        assert!(paths.iter().all(|route| route.distance(trunk) < 0.01));
        assert_eq!(DirectedWire::pick(&paths, trunk, 7.), WireHit::Ambiguous);
        assert_eq!(
            DirectedWire::pick(&paths, pos2(-500., -500.), 7.),
            WireHit::Miss
        );
        for i in [0, 1] {
            let p = paths[i].midpoint();
            assert!(paths[i].distance(p) < 0.01);
            assert!(paths[1 - i].distance(p) > 7.);
            assert_eq!(DirectedWire::pick(&paths, p, 7.), WireHit::Unique(i));
            assert_eq!(paths[i].0.last(), Some(&links[i].to.left_center()));
        }
    }

    #[test]
    fn wire_routing_directed_hit_follows_the_painted_bend_not_the_chord() {
        let a = node(0., 0.);
        let b = node(280., 85.);
        let mut paths = Vec::new();
        for style in [Spline, Manhattan, Subway] {
            let route = DirectedWire::between(style.snarl_style(), a, b, 0, 1, 1.);
            assert_eq!(route.0.first(), Some(&a.right_center()));
            assert_eq!(route.0.last(), Some(&b.left_center()));
            let label = route.midpoint();
            assert!(route.distance(label) < 0.01);
            for w in route.0.windows(2) {
                assert!(route.distance(w[0].lerp(w[1], 0.45)) < 0.01);
            }
            if style == Manhattan {
                assert!(route.distance(a.right_center().lerp(b.left_center(), 0.24)) > 10.);
            }
            paths.push(route.0);
        }
        assert!(paths[0] != paths[1] && paths[1] != paths[2] && paths[0] != paths[2]);
    }

    #[test]
    fn wire_routing_parallel_reverse_and_self_transitions_remain_pickable() {
        for style in [Spline, Manhattan, Subway] {
            let s = style.snarl_style();
            let a = node(0., 0.);
            let b = node(0., 180.);
            let f = DirectedWire::between(s, a, b, 0, 2, 1.);
            let r = DirectedWire::between(s, b, a, 1, 2, 1.);
            assert!(f.0.last().unwrap().y > f.0[0].y);
            assert!(r.0.last().unwrap().y < r.0[0].y);
            assert!(r.distance(f.midpoint()) > 7.);
            let u = DirectedWire::between(s, a, a, 0, 2, 1.);
            let v = DirectedWire::between(s, a, a, 1, 2, 1.);
            assert!(u.0.iter().all(|p| p.x >= a.right() - 0.01));
            assert!(v.distance(u.midpoint()) > 6., "{style:?}, {:?}", u.0);
            assert!(u.midpoint().x > a.right() + 10.);
        }
    }
}
