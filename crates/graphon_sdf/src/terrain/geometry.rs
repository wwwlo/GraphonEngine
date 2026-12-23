use glam::{Vec2, Vec3, Vec3Swizzles};

pub(super) fn vertex(words: &[[f32; 4]], i: usize) -> Vec3 {
    Vec3::from_array(words[i][..3].try_into().unwrap())
}
pub(super) fn vertices(words: &[[f32; 4]], id: usize) -> [Vec3; 3] {
    [0, 1, 2].map(|i| vertex(words, 3 * id + i))
}
/// Ericson's closest-point regions, not the height gap (which is wrong on slopes).
pub(super) fn distance2(p: Vec3, [a, b, c]: [Vec3; 3]) -> f32 {
    let ab = b - a;
    let ac = c - a;
    let ap = p - a;
    let d1 = ab.dot(ap);
    let d2 = ac.dot(ap);
    if d1 <= 0. && d2 <= 0. {
        return ap.length_squared();
    }
    let bp = p - b;
    let d3 = ab.dot(bp);
    let d4 = ac.dot(bp);
    if d3 >= 0. && d4 <= d3 {
        return bp.length_squared();
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0. && d1 >= 0. && d3 <= 0. {
        return (ap - ab * (d1 / (d1 - d3))).length_squared();
    }
    let cp = p - c;
    let d5 = ab.dot(cp);
    let d6 = ac.dot(cp);
    if d6 >= 0. && d5 <= d6 {
        return cp.length_squared();
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0. && d2 >= 0. && d6 <= 0. {
        return (ap - ac * (d2 / (d2 - d6))).length_squared();
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0. && (d4 - d3) >= 0. && (d5 - d6) >= 0. {
        return (bp - (c - b) * ((d4 - d3) / ((d4 - d3) + (d5 - d6)))).length_squared();
    }
    let n = ab.cross(ac);
    ap.dot(n).powi(2) / n.length_squared()
}
#[derive(Clone, Copy, Default)]
pub(super) struct Column {
    pub height: Option<f32>,
    pub owner: u32,
    pub top: Option<f32>,
    pub ambiguous: bool,
}
impl Column {
    pub fn heightfield(self) -> bool {
        self.height.is_some() && !self.ambiguous
    }
    pub fn add(&mut self, q: Vec2, [a, b, c]: [Vec3; 3], owner: u32) {
        let u = b.xz() - a.xz();
        let v = c.xz() - a.xz();
        let w = q - a.xz();
        let det = u.perp_dot(v);
        let scale = u.length() * v.length();
        if det.abs() <= 4. * f32::EPSILON * scale {
            // A vertical/collapsed projection is a two-sided sheet, not a height.
            let eps = (1. + q.abs().max_element()) * 2. * f32::EPSILON;
            if [(a.xz(), b.xz()), (b.xz(), c.xz()), (c.xz(), a.xz())]
                .iter()
                .any(|&(s, e)| {
                    let d = e - s;
                    let t = ((q - s).dot(d) / d.length_squared().max(1e-30)).clamp(0., 1.);
                    (q - s - t * d).length_squared() <= eps * eps
                })
            {
                self.ambiguous = true;
                let top = a.y.max(b.y).max(c.y);
                self.top = Some(self.top.map_or(top, |h| h.max(top)));
            }
            return;
        }
        let v1 = w.perp_dot(v) / det;
        let v2 = u.perp_dot(w) / det;
        const EDGE: f32 = 8. * f32::EPSILON;
        if v1 < -EDGE || v2 < -EDGE || v1 + v2 > 1. + EDGE {
            return;
        }
        let h = a.y + v1 * (b.y - a.y) + v2 * (c.y - a.y);
        self.top = Some(self.top.map_or(h, |old| old.max(h)));
        if det > 0. {
            self.ambiguous = true;
        } // downward-facing ceiling/underside
        if let Some(old) = self.height {
            if (h - old).abs() > 4. * f32::EPSILON * (1. + old.abs().max(h.abs())) {
                self.ambiguous = true;
            }
            self.owner = self.owner.min(owner);
        } else {
            self.height = Some(h);
            self.owner = owner;
        }
    }
}

/// Clip in f64 so a very long diagonal triangle doesn't give every tile its whole
/// height range. Closed tile planes deliberately keep zero-width edge coverage.
pub(super) fn clipped_y(tri: [Vec3; 3], min: Vec2, max: Vec2) -> Option<(f32, f32)> {
    let mut poly = [glam::DVec3::ZERO; 12];
    let mut len = 3;
    for (i, p) in tri.into_iter().enumerate() {
        poly[i] = p.as_dvec3();
    }
    for (axis, lo, cut) in [
        (0, true, min.x),
        (0, false, max.x),
        (2, true, min.y),
        (2, false, max.y),
    ] {
        if len == 0 {
            return None;
        }
        let mut out = [glam::DVec3::ZERO; 12];
        let mut n = 0;
        let mut prev = poly[len - 1];
        for &cur in &poly[..len] {
            let d0 = prev[axis] - cut as f64;
            let d1 = cur[axis] - cut as f64;
            let in0 = if lo { d0 >= 0. } else { d0 <= 0. };
            let in1 = if lo { d1 >= 0. } else { d1 <= 0. };
            if in0 != in1 {
                out[n] = prev + (cur - prev) * (d0 / (d0 - d1));
                n += 1;
            }
            if in1 {
                out[n] = cur;
                n += 1;
            }
            prev = cur;
        }
        poly = out;
        len = n;
    }
    if len == 0 {
        return None;
    }
    Some(
        poly[..len]
            .iter()
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), p| {
                (lo.min(p.y as f32), hi.max(p.y as f32))
            }),
    )
}
pub(super) fn nearest2(tree: &crate::bvh::SdfBvh, p: Vec3, max2: f32) -> f32 {
    let bbox_dist = |i: usize| {
        let n = &tree.nodes[i];
        let lo = Vec3::new(n.min[0], n.min[1], n.min[2]);
        let hi = Vec3::new(n.max[0], n.max[1], n.max[2]);
        (lo - p).max(p - hi).max(Vec3::ZERO).length_squared()
    };
    let mut best = max2;
    let mut stack = [0u32; 64];
    let mut len = 1;
    while len != 0 {
        len -= 1;
        let i = stack[len] as usize;
        if bbox_dist(i) >= best {
            continue;
        }
        let [left, right, first, count] = tree.nodes[i].meta;
        if count != 0 {
            for id in first..first + count {
                best = best.min(distance2(p, vertices(&tree.triangles, id as usize)));
            }
        } else {
            let dl = bbox_dist(left as usize);
            let dr = bbox_dist(right as usize);
            let order = if dl <= dr {
                [(right, dr), (left, dl)]
            } else {
                [(left, dl), (right, dr)]
            };
            for (child, d) in order {
                if d < best {
                    stack[len] = child;
                    len += 1;
                }
            }
        }
    }
    best
}
