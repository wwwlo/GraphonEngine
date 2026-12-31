use super::{
    WireStyle, routed_wire_points,
    wire::{organic_wire_points, rounded_route},
};
use egui::{Pos2, Rect, pos2, vec2};
use std::{collections::BTreeMap, sync::Arc};

/// One edge, keyed by its output port; never by a positional hash.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BusLink {
    /// Stable source port/group identity within this batch.
    pub source: u64,
    /// Position of the output port.
    pub from: Pos2,
    /// Position of the input port.
    pub to: Pos2,
}

/// Compute bus paths in input order without mutating graph topology.
pub fn bus_wire_paths(links: &[BusLink], frame_size: f32, corner_radius: f32) -> Vec<Vec<Pos2>> {
    bus_wire_paths_with_obstacles(links, frame_size, corner_radius, &[], 0.0)
}

/// Routes compatible forward fan-outs along one common horizontal lead and vertical
/// backbone per producer. Reversed, blocked and singleton connections keep independent
/// routes. Endpoint boxes are exempt; all coordinates and distances are in the same space.
pub fn bus_wire_paths_with_obstacles(
    links: &[BusLink],
    frame_size: f32,
    corner_radius: f32,
    obstacles: &[Rect],
    clearance: f32,
) -> Vec<Vec<Pos2>> {
    let frame = finite_positive(frame_size, 16.0).max(1.0);
    let radius = finite_positive(corner_radius, 0.0);
    let gap = finite_positive(clearance, 0.0);
    let mut groups = BTreeMap::<(u64, u32, u32), Vec<usize>>::new();
    for (i, l) in links.iter().enumerate() {
        if l.from.is_finite() && l.to.is_finite() && l.to.x - l.from.x >= frame * 0.75 {
            groups
                .entry((l.source, l.from.x.to_bits(), l.from.y.to_bits()))
                .or_default()
                .push(i);
        }
    }
    let mut paths = vec![Vec::new(); links.len()];
    for group in groups.values().filter(|g| g.len() >= 2) {
        let start = links[group[0]].from;
        let dx = group
            .iter()
            .map(|&i| links[i].to.x - start.x)
            .fold(f32::INFINITY, f32::min);
        // Keep room for the ingress and choose the same channel for the entire fan.
        let preferred = dx.min(frame * 4.0) * 0.5;
        let mut best = Vec::new();
        // Search only three deterministic lanes. Never scan all possible obstacles as lanes.
        for offset in [preferred, dx * 0.25, dx * 0.75] {
            let channel = start.x + offset;
            let mut candidates = Vec::with_capacity(group.len());
            for &i in group {
                let to = links[i].to;
                let path = rounded_route(
                    &[start, pos2(channel, start.y), pos2(channel, to.y), to],
                    radius,
                );
                if clear(&path, obstacles, gap) {
                    candidates.push((i, path));
                }
            }
            if candidates.len() > best.len() {
                best = candidates;
            }
            if best.len() == group.len() {
                break;
            }
        }
        if best.len() >= 2 {
            for (i, p) in best {
                paths[i] = p;
            }
        }
    }
    for (p, l) in paths.iter_mut().zip(links) {
        if !p.is_empty() || !l.from.is_finite() || !l.to.is_finite() {
            continue;
        }
        *p = routed_wire_points(
            WireStyle::AxisAligned {
                corner_radius: radius,
            },
            frame,
            l.from,
            l.to,
        );
        if l.to.x <= l.from.x
            && let Some((owner_index, owner)) = obstacles
                .iter()
                .enumerate()
                .find(|(_, r)| r.expand(gap).contains(l.from) && r.expand(gap).contains(l.to))
        {
            let others: Vec<_> = obstacles
                .iter()
                .enumerate()
                .filter_map(|(i, r)| (i != owner_index).then_some(*r))
                .collect();
            let loop_path =
                super::wire::organic_feedback_points(frame, l.from, l.to, *owner, &others, gap);
            if loop_path.len() >= 2 {
                *p = loop_path;
                continue;
            }
        }
        if !clear(p, obstacles, gap) {
            let relevant: Vec<_> = obstacles
                .iter()
                .copied()
                .filter(|r| !endpoint_box(*r, l.from, l.to, gap))
                .collect();
            let detour = organic_wire_points(frame, l.from, l.to, &relevant, gap);
            if clear(&detour, &relevant, gap) && detour.len() > 1 {
                *p = detour;
            }
        }
    }
    paths
}

fn finite_positive(x: f32, default: f32) -> f32 {
    if x.is_finite() { x.max(0.0) } else { default }
}
fn endpoint_box(r: Rect, from: Pos2, to: Pos2, gap: f32) -> bool {
    let r = r.expand(gap);
    r.contains(from) || r.contains(to)
}
fn clear(p: &[Pos2], obs: &[Rect], gap: f32) -> bool {
    let (Some(&from), Some(&to)) = (p.first(), p.last()) else {
        return false;
    };
    let bounds = Rect::from_points(p).expand(gap);
    !obs.iter().any(|r| {
        bounds.intersects(*r)
            && !endpoint_box(*r, from, to, gap)
            && p.windows(2)
                .any(|s| segment_hits_rect(s[0], s[1], r.expand(gap)))
    })
}
// Slab intersection on the finite segment (not the infinite line).
fn segment_hits_rect(a: Pos2, b: Pos2, r: Rect) -> bool {
    let mut near = 0.0_f32;
    let mut far = 1.0_f32;
    for (p, d, lo, hi) in [
        (a.x, b.x - a.x, r.min.x, r.max.x),
        (a.y, b.y - a.y, r.min.y, r.max.y),
    ] {
        if d == 0.0 {
            if p < lo || p > hi {
                return false;
            }
        } else {
            let u = (lo - p) / d;
            let v = (hi - p) / d;
            near = near.max(u.min(v));
            far = far.min(u.max(v));
            if near > far {
                return false;
            }
        }
    }
    true
}

#[derive(Clone, Default)]
pub(super) struct BusCache {
    links: Vec<BusLink>,
    obstacles: Vec<Rect>,
    params: [f32; 3],
    paths: Arc<Vec<Vec<Pos2>>>,
}

impl BusCache {
    pub(super) fn routes(
        &mut self,
        links: &[BusLink],
        obstacles: &[Rect],
        params: [f32; 3],
    ) -> Arc<Vec<Vec<Pos2>>> {
        if self.links != links || self.obstacles != obstacles || self.params != params {
            self.paths = Arc::new(bus_wire_paths_with_obstacles(
                links, params[0], params[1], obstacles, params[2],
            ));
            self.links.clear();
            self.links.extend_from_slice(links);
            self.obstacles.clear();
            self.obstacles.extend_from_slice(obstacles);
            self.params = params;
        }
        self.paths.clone()
    }
}

/// Open arrowhead in [left wing, tip, right wing] order, aligned to the
/// last non-degenerate rendered segment; too-short edges do not grow oversized arrows.
pub fn wire_arrowhead(points: &[Pos2], length: f32) -> Option<[Pos2; 3]> {
    let (&tip, tail) = points.split_last()?;
    if !tip.is_finite() || !length.is_finite() || length <= 0.0 {
        return None;
    }
    let &prev = tail
        .iter()
        .rev()
        .find(|p| p.is_finite() && p.distance_sq(tip) > 0.000001)?;
    let dir = (tip - prev).normalized();
    let mut run = 0.0;
    for ab in points.windows(2).rev() {
        run += ab[0].distance(ab[1]);
        if run >= length * 1.6 {
            break;
        }
    }
    let len = length.min(run * 0.6);
    let base = tip - dir * len;
    let wing = vec2(-dir.y, dir.x) * (len * 0.47);
    Some([base + wing, tip, base - wing])
}

pub(super) fn painted_arrow(s: &[egui::Shape], length: f32) -> Option<[Pos2; 3]> {
    match s.last()? {
        egui::Shape::LineSegment { points, .. } => wire_arrowhead(points, length),
        egui::Shape::Path(p) => wire_arrowhead(&p.points, length),
        egui::Shape::QuadraticBezier(b) => wire_arrowhead(&b.points, length),
        egui::Shape::CubicBezier(b) => wire_arrowhead(&b.points, length),
        _ => None,
    }
}

pub(super) fn path_distance(points: &[Pos2], p: Pos2) -> f32 {
    if points.len() < 2 {
        return f32::INFINITY;
    }
    points
        .windows(2)
        .map(|w| {
            let v = w[1] - w[0];
            let l = v.length_sq();
            if l <= f32::EPSILON {
                return w[0].distance(p);
            }
            let t = ((p - w[0]).dot(v) / l).clamp(0.0, 1.0);
            (w[0] + v * t).distance(p)
        })
        .fold(f32::INFINITY, f32::min)
}

/// A tied hit on a shared trunk has no unambiguous edge identity.
#[derive(Default)]
pub(super) struct Nearest<T> {
    hit: Option<(f32, T)>,
    tied: bool,
}
impl<T: Copy> Nearest<T> {
    pub(super) fn new() -> Self {
        Self {
            hit: None,
            tied: false,
        }
    }
    pub(super) fn consider(&mut self, d: f32, threshold: f32, t: T) {
        if !d.is_finite() || d > threshold {
            return;
        }
        match self.hit {
            None => {
                self.hit = Some((d, t));
                self.tied = false;
            }
            Some((best, _)) if d < best - 0.01 => {
                self.hit = Some((d, t));
                self.tied = false;
            }
            Some((best, _)) if (best - d).abs() <= 0.01 => {
                self.tied = true;
            }
            _ => {}
        }
    }
    pub(super) fn has_hit(&self) -> bool {
        self.hit.is_some()
    }
    pub(super) fn unique(&self) -> Option<T> {
        self.hit.filter(|_| !self.tied).map(|(_, t)| t)
    }
}
// Paint shared portions once at normal weight. The per-edge paths used for
// hit testing and arrows are never shortened or concatenated.
#[derive(Default)]
pub(super) struct BusInk {
    axes: std::collections::HashMap<(u64, u32, [u8; 4], bool, u32), BTreeMap<u32, f32>>,
    chords: std::collections::HashSet<(u64, u32, [u8; 4], [u32; 4])>,
}
fn ordered(x: f32) -> u32 {
    let b = if x == 0.0 { 0 } else { x.to_bits() };
    if b >> 31 != 0 { !b } else { b ^ 0x8000_0000 }
}
fn original(k: u32) -> f32 {
    f32::from_bits(if k >> 31 != 0 { k ^ 0x8000_0000 } else { !k })
}
impl BusInk {
    pub(super) fn paint(
        &mut self,
        shapes: &mut Vec<egui::Shape>,
        source: u64,
        p: &[Pos2],
        stroke: egui::Stroke,
    ) {
        let color = stroke.color.to_array();
        let width = stroke.width.to_bits();
        let mut run = Vec::new();
        let mut add = |a: Pos2, b: Pos2| {
            if run.last() != Some(&a) {
                if run.len() >= 2 {
                    shapes.push(egui::Shape::line(std::mem::take(&mut run), stroke));
                }
                run.push(a);
            }
            run.push(b);
        };
        for ab in p.windows(2) {
            let (a, b) = (ab[0], ab[1]);
            if a == b {
                continue;
            }
            if a.x == b.x || a.y == b.y {
                let vert = a.x == b.x;
                let (v, start, end) = if vert {
                    (a.x, a.y, b.y)
                } else {
                    (a.y, a.x, b.x)
                };
                let axis = self
                    .axes
                    .entry((source, width, color, vert, ordered(v)))
                    .or_default();
                let (lo, hi) = (start.min(end), start.max(end));
                let at = |t| if vert { pos2(v, t) } else { pos2(t, v) };
                // Sorted non-overlapping intervals. Touching ranges are coalesced.
                let first = axis
                    .range(..=ordered(lo))
                    .next_back()
                    .filter(|&(_, &last)| last >= lo)
                    .map_or(ordered(lo), |(&k, _)| k);
                let covered: smallvec::SmallVec<[(u32, f32); 4]> = axis
                    .range(first..=ordered(hi))
                    .map(|(&k, &x)| (k, x))
                    .collect();
                let mut left = lo;
                let mut union_lo = lo;
                let mut union_hi = hi;
                let mut fresh: smallvec::SmallVec<[(f32, f32); 4]> = smallvec::SmallVec::new();
                for (k, last) in covered {
                    let begin = original(k);
                    if left < begin {
                        fresh.push((left, begin.min(hi)));
                    }
                    left = left.max(last);
                    union_lo = union_lo.min(begin);
                    union_hi = union_hi.max(last);
                    axis.remove(&k);
                }
                if left < hi {
                    fresh.push((left, hi));
                }
                axis.insert(ordered(union_lo), union_hi);
                if start < end {
                    for (l, r) in fresh {
                        add(at(l), at(r));
                    }
                } else {
                    for (l, r) in fresh.into_iter().rev() {
                        add(at(r), at(l));
                    }
                }
            } else {
                let mut a_key = [ordered(a.x), ordered(a.y)];
                let mut b_key = [ordered(b.x), ordered(b.y)];
                if a_key > b_key {
                    std::mem::swap(&mut a_key, &mut b_key);
                }
                if self.chords.insert((
                    source,
                    width,
                    color,
                    [a_key[0], a_key[1], b_key[0], b_key[1]],
                )) {
                    add(a, b);
                }
            }
        }
        if run.len() >= 2 {
            shapes.push(egui::Shape::line(run, stroke));
        }
    }
}
#[cfg(test)]
mod tests;
