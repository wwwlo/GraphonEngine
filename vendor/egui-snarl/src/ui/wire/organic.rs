//! Collision-checked organic connectors. Rectangles, clearance and ports use the same coordinates.
use egui::{Pos2, Rect, pos2, vec2};

use super::{bezier_draw_samples_number_3, rounded_route, sample_bezier};

const MAX_ACTIVE: usize = 24;
const MAX_REPLANS: usize = 6;

/// Sample a curved connector, from output to input, avoiding the interiors of
/// all supplied rectangles plus `clearance`. Exclude the two port owners.
/// An empty vector means no validated route was found within the routing budget;
/// it does not mean an unobstructed direct segment. The samples *are* the geometry:
/// connect them linearly for both painting and picking, without refitting a spline.
pub fn organic_wire_points(
    frame_size: f32,
    from: Pos2,
    to: Pos2,
    obstacles: &[Rect],
    clearance: f32,
) -> Vec<Pos2> {
    if !from.is_finite() || !to.is_finite() || !frame_size.is_finite() || !clearance.is_finite() {
        return Vec::new();
    }
    let clearance = clearance.max(0.0);
    let rects: Vec<_> = obstacles
        .iter()
        .filter(|r| r.is_positive() && r.is_finite())
        .map(|r| r.expand(clearance))
        .collect();
    if rects
        .iter()
        .any(|&r| !r.is_finite() || inside(from, r) || inside(to, r))
    {
        return Vec::new();
    }
    if from == to {
        return vec![from];
    }
    let frame = frame_size.max(0.0).min(from.distance(to) * 0.5);
    let direct = direct_curve(from, to, frame);
    let mut active: Vec<Rect> = Vec::new();
    let mut path = direct;
    let lead = vec2(frame, 0.);
    let start = if clear_segment(from, from + lead, &rects) {
        from + lead
    } else {
        from
    };
    let end = if clear_segment(to - lead, to, &rects) {
        to - lead
    } else {
        to
    };
    let radius = frame.max(1.0) * 0.75;
    for _ in 0..MAX_REPLANS {
        let bounds = Rect::from_points(&path);
        let mut blocked = false;
        for &r in &rects {
            if bounds.intersects(r) && path.windows(2).any(|s| cuts(s[0], s[1], r)) {
                blocked = true;
                if !active.contains(&r) {
                    if active.len() == MAX_ACTIVE {
                        return envelope(from, start, end, to, radius, &rects);
                    }
                    active.push(r);
                }
            }
        }
        if !blocked {
            return path;
        }
        // Stable tie breaks if a document enumerates the same nodes in a different order.
        active.sort_by(|a, b| {
            a.min
                .x
                .total_cmp(&b.min.x)
                .then(a.min.y.total_cmp(&b.min.y))
                .then(a.max.x.total_cmp(&b.max.x))
                .then(a.max.y.total_cmp(&b.max.y))
        });
        let Some(mut knots) = visibility_path(start, end, &active, radius * 0.5)
            .or_else(|| visibility_path(start, end, &active, 0.0))
        else {
            return envelope(from, start, end, to, radius, &rects);
        };
        if knots[0] != from {
            knots.insert(0, from);
        }
        if *knots.last().unwrap() != to {
            knots.push(to);
        }
        path = smooth_clear(&knots, radius, &active);
    }
    if clear_path(&path, &rects) {
        path
    } else {
        envelope(from, start, end, to, radius, &rects)
    }
}

fn direct_curve(a: Pos2, b: Pos2, frame: f32) -> Vec<Pos2> {
    if frame == 0. {
        return vec![a, b];
    }
    if a.x >= b.x && (a.y - b.y).abs() < 2. * frame {
        // A backward cubic with level pins would collapse onto itself.
        let lane = a.y.max(b.y) + frame;
        return rounded_route(
            &[
                a,
                pos2(a.x + frame, a.y),
                pos2(a.x + frame, lane),
                pos2(b.x - frame, lane),
                pos2(b.x - frame, b.y),
                b,
            ],
            frame,
        );
    }
    let v = vec2(frame, 0.);
    let controls = [a, a + v, b - v, b];
    let n = bezier_draw_samples_number_3(&controls, 0.35);
    (0..n)
        .map(|i| {
            if i == 0 {
                a
            } else if i + 1 == n {
                b
            } else {
                sample_bezier(&controls, i as f32 / (n - 1) as f32)
            }
        })
        .collect()
}

fn inside(p: Pos2, r: Rect) -> bool {
    r.min.x < p.x && p.x < r.max.x && r.min.y < p.y && p.y < r.max.y
}

/// Clip against the OPEN interior. A diagonal entering exactly at a corner
/// still intersects; travelling along a rectangle boundary is allowed.
fn cuts(a: Pos2, b: Pos2, r: Rect) -> bool {
    let (mut lo, mut hi) = (0.0f64, 1.0f64);
    for (a, b, min, max) in [(a.x, b.x, r.min.x, r.max.x), (a.y, b.y, r.min.y, r.max.y)] {
        if a.max(b) <= min || a.min(b) >= max {
            return false;
        }
        if a != b {
            let d = f64::from(b) - f64::from(a);
            let u = (f64::from(min) - f64::from(a)) / d;
            let v = (f64::from(max) - f64::from(a)) / d;
            lo = lo.max(u.min(v));
            hi = hi.min(u.max(v));
            if lo >= hi {
                return false;
            }
        }
    }
    true
}

fn clear_segment(a: Pos2, b: Pos2, rects: &[Rect]) -> bool {
    a.is_finite() && b.is_finite() && !rects.iter().any(|&r| cuts(a, b, r))
}
fn clear_path(p: &[Pos2], rects: &[Rect]) -> bool {
    !p.is_empty() && p.windows(2).all(|s| clear_segment(s[0], s[1], rects))
}

/// Euclidean visibility graph, built only for obstacles reached by a previous
/// candidate. A* visits at most 2+4*MAX_ACTIVE vertices, without a dense matrix.
fn visibility_path(a: Pos2, b: Pos2, rects: &[Rect], pad: f32) -> Option<Vec<Pos2>> {
    if a == b {
        return Some(vec![a]);
    }
    let mut pts = vec![a, b];
    for r in rects {
        let p = r.expand(pad);
        for c in [
            p.left_top(),
            p.right_top(),
            p.left_bottom(),
            p.right_bottom(),
        ] {
            if !rects.iter().any(|&other| inside(c, other)) && !pts.contains(&c) {
                pts.push(c);
            }
        }
    }
    let n = pts.len();
    let mut dist = vec![f32::INFINITY; n];
    dist[0] = 0.;
    let mut prev = vec![0usize; n];
    let mut done = vec![false; n];
    loop {
        let i = (0..n)
            .filter(|&j| !done[j] && dist[j].is_finite())
            .min_by(|&j, &k| {
                (dist[j] + pts[j].distance(b)).total_cmp(&(dist[k] + pts[k].distance(b)))
            })?;
        if i == 1 {
            break;
        }
        done[i] = true;
        for j in 1..n {
            if done[j] {
                continue;
            }
            let d = dist[i] + pts[i].distance(pts[j]);
            if d < dist[j] && clear_segment(pts[i], pts[j], rects) {
                dist[j] = d;
                prev[j] = i;
            }
        }
    }
    let mut idx = 1;
    let mut path = vec![b];
    while idx != 0 {
        idx = prev[idx];
        path.push(pts[idx]);
    }
    path.reverse();
    Some(path)
}

fn smooth_clear(knots: &[Pos2], radius: f32, rects: &[Rect]) -> Vec<Pos2> {
    for k in [1.0, 0.5, 0.125] {
        let p = rounded_route(knots, radius * k);
        if clear_path(&p, rects) {
            return p;
        }
    }
    // Corner fillets can enter an obstacle in a tight passage. The original
    // polygonal path is already certified; never substitute an unchecked chord.
    knots.to_vec()
}

/// Bounded fallback for dense layouts: try four outer channels. A candidate is
/// accepted only if its two access legs, channel and rounded corners are clear.
fn envelope(
    from: Pos2,
    start: Pos2,
    end: Pos2,
    to: Pos2,
    radius: f32,
    rects: &[Rect],
) -> Vec<Pos2> {
    let outer = rects
        .iter()
        .fold(Rect::from_two_pos(start, end), |bb, &r| bb.union(r))
        .expand(radius.max(1.));
    let mut best = Vec::new();
    let mut length = f32::INFINITY;
    for (s, e) in [
        (pos2(start.x, outer.min.y), pos2(end.x, outer.min.y)),
        (pos2(start.x, outer.max.y), pos2(end.x, outer.max.y)),
        (pos2(outer.min.x, start.y), pos2(outer.min.x, end.y)),
        (pos2(outer.max.x, start.y), pos2(outer.max.x, end.y)),
    ] {
        let mut p = vec![from, start, s, e, end, to];
        p.dedup();
        if clear_path(&p, rects) {
            let candidate = smooth_clear(&p, radius, rects);
            let d = candidate.windows(2).map(|w| w[0].distance(w[1])).sum();
            if d < length {
                length = d;
                best = candidate;
            }
        }
    }
    best
}
/// Route a feedback edge around its own node. Only the horizontal port leads
/// may penetrate the owner rectangle. Other obstacles (excluding the owner)
/// remain blocked along the entire connection. Returns empty when infeasible.
pub fn organic_feedback_points(
    frame_size: f32,
    from: Pos2,
    to: Pos2,
    owner: Rect,
    obstacles: &[Rect],
    clearance: f32,
) -> Vec<Pos2> {
    if !owner.is_finite() || !owner.is_positive() || !clearance.is_finite() {
        return Vec::new();
    }
    let pad = clearance.max(0.0);
    let extent = owner.expand(pad);
    let gap = (frame_size.max(0.) * 0.25).max(0.5);
    let start = pos2(from.x.max(extent.right() + gap), from.y);
    let end = pos2(to.x.min(extent.left() - gap), to.y);
    if obstacles.iter().any(|r| {
        r.is_positive() && (cuts(from, start, r.expand(pad)) || cuts(end, to, r.expand(pad)))
    }) {
        return Vec::new();
    }
    let mut blockers = Vec::with_capacity(obstacles.len() + 1);
    blockers.extend_from_slice(obstacles);
    blockers.push(owner);
    let mut path = organic_wire_points(frame_size, start, end, &blockers, pad);
    if !path.is_empty() {
        if start != from {
            path.insert(0, from);
        }
        if end != to {
            path.push(to);
        }
    }
    path
}
#[cfg(test)]
mod tests;
