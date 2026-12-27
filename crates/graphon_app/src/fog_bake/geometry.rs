//! Chunked engine SAH triangle BVHs. Exact primitive queries use double precision;
//! metric and vertical axes are in world space even for a rotated bake box.
use super::{check_cancel, BakeSource, FogRuleMode, Triangle};
use glam::{DVec3, Vec3};
use graphon_render::{
    mesh::CpuMesh,
    tri_bvh::{TriBvh, NODE_AXIS_LEAF},
};
use std::{collections::BTreeMap, sync::atomic::AtomicBool};
const BLOCK: usize = 1024;
type Vertex = [u32; 3];
pub(super) struct Object<'a> {
    pub source: &'a BakeSource,
    pub closed: bool,
    blocks: Vec<Block>,
    top: TriBvh,
    lo: Vec3,
    hi: Vec3,
}
struct Block {
    tree: TriBvh,
    base: usize,
}
impl<'a> Object<'a> {
    pub fn new(source: &'a BakeSource, inside: bool, cancel: &AtomicBool) -> Result<Self, String> {
        let mut blocks = Vec::new();
        let mut lo = Vec3::splat(f32::INFINITY);
        let mut hi = -lo;
        let mut edges: BTreeMap<(Vertex, Vertex), (u32, i32)> = BTreeMap::new();
        let mut valid = true;
        for (i, chunk) in source.triangles.chunks(BLOCK).enumerate() {
            check_cancel(cancel)?;
            let mut cpu = CpuMesh {
                vertices: Vec::with_capacity(chunk.len() * 3),
                indices: (0..(chunk.len() * 3) as u32).collect(),
            };
            for &tri in chunk {
                let [a, b, c] = tri.map(|a| Vec3::from_array(a).as_dvec3());
                if [a, b, c]
                    .iter()
                    .any(|v| !v.is_finite() || v.abs().max_element() > 1e15)
                {
                    return Err(format!("Source {}: nonfinite triangle", source.id));
                }
                if (b - a).cross(c - a).length_squared() == 0. {
                    valid = false;
                }
                for v in tri {
                    let p = Vec3::from_array(v);
                    lo = lo.min(p);
                    hi = hi.max(p);
                    let mut vert = [0.; 16];
                    vert[..3].copy_from_slice(&v);
                    cpu.vertices.push(vert);
                }
                if inside {
                    let v = tri.map(|p| p.map(|x| if x == 0. { 0 } else { x.to_bits() }));
                    for (a, b) in [(v[0], v[1]), (v[1], v[2]), (v[2], v[0])] {
                        let e = edges.entry((a.min(b), a.max(b))).or_default();
                        e.0 += 1;
                        e.1 += if a < b { 1 } else { -1 };
                    }
                }
            }
            blocks.push(Block {
                tree: TriBvh::build(&cpu),
                base: i * BLOCK,
            });
        }
        let closed = inside
            && valid
            && (hi - lo).min_element() > 0.
            && edges.values().all(|&(n, d)| n == 2 && d == 0);
        // Encode each block AABB as a diagonal pseudo-triangle. The engine SAH
        // builder sees exactly its bounds; top-level traversal never intersects
        // these pseudo-primitives.
        let mut cpu = CpuMesh {
            vertices: Vec::with_capacity(blocks.len() * 3),
            indices: (0..(blocks.len() * 3) as u32).collect(),
        };
        for b in &blocks {
            let n = &b.tree.nodes[0];
            let lo = Vec3::from_array(n.min);
            let hi = Vec3::from_array(n.max);
            for p in [lo, hi, (lo + hi) * 0.5] {
                let mut v = [0.; 16];
                v[..3].copy_from_slice(&p.to_array());
                cpu.vertices.push(v);
            }
        }
        let top = TriBvh::build(&cpu);
        let mut object = Self {
            top,
            source,
            closed,
            blocks,
            lo,
            hi,
        };
        if object.closed {
            object.closed = object.valid_solid(cancel)?;
        }
        Ok(object)
    }
    // Broadphase on existing triangle BVH; candidate test budget avoids unbounded
    // work for almost coincident pathological meshes. Ambiguity fails closed.
    fn valid_solid(&self, cancel: &AtomicBool) -> Result<bool, String> {
        let mut checks = 0usize;
        let limit = self.source.triangles.len().saturating_mul(512).max(8192);
        for (i, tri) in self.source.triangles.iter().enumerate() {
            check_cancel(cancel)?;
            let [a, b, c] = tri.map(Vec3::from_array);
            let lo = a.min(b).min(c);
            let hi = a.max(b).max(c);
            let mut failed = false;
            self.visit_indexed(
                |l, h| l.cmple(hi).all() && h.cmpge(lo).all(),
                |j| {
                    if j <= i {
                        return true;
                    }
                    checks += 1;
                    if checks > limit
                        || (checks % 1024 == 0 && cancel.load(std::sync::atomic::Ordering::Relaxed))
                        || super::solid::overlaps(tri, &self.source.triangles[j])
                    {
                        failed = true;
                        return false;
                    }
                    true
                },
            );
            check_cancel(cancel)?;
            if failed {
                return Ok(false);
            }
        }
        Ok(true)
    }
    fn visit_indexed(
        &self,
        mut bounds: impl FnMut(Vec3, Vec3) -> bool,
        mut triangle: impl FnMut(usize) -> bool,
    ) {
        if !bounds(self.lo, self.hi) {
            return;
        }
        let mut stack = [0usize; 64];
        let mut len = 1;
        while len > 0 {
            len -= 1;
            let node = &self.top.nodes[stack[len]];
            if !bounds(Vec3::from_array(node.min), Vec3::from_array(node.max)) {
                continue;
            }
            if node.axis == NODE_AXIS_LEAF {
                for &idx in &self.top.tri_order[node.a as usize..(node.a + node.b) as usize] {
                    let b = &self.blocks[idx as usize];
                    let mut sub = [0usize; 64];
                    let mut slen = 1;
                    while slen > 0 {
                        slen -= 1;
                        let n = &b.tree.nodes[sub[slen]];
                        if !bounds(Vec3::from_array(n.min), Vec3::from_array(n.max)) {
                            continue;
                        }
                        if n.axis == NODE_AXIS_LEAF {
                            for &i in &b.tree.tri_order[n.a as usize..(n.a + n.b) as usize] {
                                if !triangle(b.base + i as usize) {
                                    return;
                                }
                            }
                        } else {
                            sub[slen] = n.a as usize;
                            sub[slen + 1] = n.b as usize;
                            slen += 2;
                        }
                    }
                }
            } else {
                stack[len] = node.a as usize;
                stack[len + 1] = node.b as usize;
                len += 2;
            }
        }
    }
    fn visit(
        &self,
        mut bounds: impl FnMut(Vec3, Vec3, f64) -> bool,
        mut triangle: impl FnMut(&Triangle, &mut f64),
        state: &mut f64,
    ) {
        // The current closest hit shrinks the traversal bound as leaves are visited.
        let value = std::cell::Cell::new(*state);
        self.visit_indexed(
            |lo, hi| bounds(lo, hi, value.get()),
            |i| {
                let mut v = value.get();
                triangle(&self.source.triangles[i], &mut v);
                value.set(v);
                true
            },
        );
        *state = value.get();
    }
    pub fn distance(&self, p: Vec3, mode: FogRuleMode, limit: f32) -> Option<f32> {
        let mut best = f64::INFINITY;
        if mode == FogRuleMode::AroundSurface {
            let limit2 = (limit as f64).powi(2);
            let pd = p.as_dvec3();
            self.visit(
                |lo, hi, best| {
                    let v = (lo.as_dvec3() - pd)
                        .max(pd - hi.as_dvec3())
                        .max(DVec3::ZERO);
                    v.length_squared() <= best.min(limit2)
                },
                |tri, best| {
                    let [a, b, c] = tri.map(|p| Vec3::from_array(p).as_dvec3());
                    *best = best.min(distance_sq(pd, a, b, c));
                },
                &mut best,
            );
            best = best.sqrt();
        } else {
            let above = mode == FogRuleMode::AboveSurface;
            self.visit(
                |lo, hi, best| {
                    let ymax = best.min(limit as f64);
                    p.x >= lo.x
                        && p.x <= hi.x
                        && p.z >= lo.z
                        && p.z <= hi.z
                        && if above {
                            p.y >= lo.y && p.y as f64 - hi.y as f64 <= ymax
                        } else {
                            p.y <= hi.y && lo.y as f64 - p.y as f64 <= ymax
                        }
                },
                |tri, best| {
                    if let Some(h) = projected(p, tri, 1, false) {
                        let d = if above { -h } else { h };
                        if d >= 0. {
                            *best = best.min(d);
                        }
                    }
                },
                &mut best,
            );
        }
        (best <= limit as f64).then_some(best as f32)
    }
    pub fn contains(&self, p: Vec3) -> bool {
        if !p.cmpge(self.lo).all() || !p.cmple(self.hi).all() {
            return false;
        }
        let mut hits = 0.;
        self.visit(
            |lo, hi, _| hi.x >= p.x && p.y >= lo.y && p.y <= hi.y && p.z >= lo.z && p.z <= hi.z,
            |tri, hits| {
                if projected(p, tri, 0, true).is_some_and(|t| t > 0.) {
                    *hits += 1.;
                }
            },
            &mut hits,
        );
        hits as u64 % 2 == 1
    }
}
// Ray projected to the orthogonal 2D triangle. A half-open top-left edge convention
// for parity counts a shared edge exactly once (not twice and not zero).
fn projected(p: Vec3, tri: &Triangle, k: usize, half_open: bool) -> Option<f64> {
    let i = (k + 1) % 3;
    let j = (k + 2) % 3;
    let v = tri.map(|a| Vec3::from_array(a).as_dvec3() - p.as_dvec3());
    let edge = |a: DVec3, b: DVec3| a[i] * b[j] - a[j] * b[i];
    let [a, mut b, mut c] = v;
    let orient = edge(b - a, c - a);
    if orient == 0. {
        return None;
    }
    if orient < 0. {
        std::mem::swap(&mut b, &mut c);
    }
    let w = [edge(b, c), edge(c, a), edge(a, b)];
    for (q, (s, t)) in w.into_iter().zip([(b, c), (c, a), (a, b)]) {
        if q < 0. || (half_open && q == 0. && !(t[j] > s[j] || (t[j] == s[j] && t[i] < s[i]))) {
            return None;
        }
    }
    Some((a[k] * w[0] + b[k] * w[1] + c[k] * w[2]) / (w[0] + w[1] + w[2]))
}
fn distance_sq(p: DVec3, a: DVec3, b: DVec3, c: DVec3) -> f64 {
    let ab = b - a;
    let bc = c - b;
    let ca = a - c;
    let n = ab.cross(c - a);
    let n2 = n.length_squared();
    if n2 > 0.
        && n.dot(ab.cross(p - a)) >= 0.
        && n.dot(bc.cross(p - b)) >= 0.
        && n.dot(ca.cross(p - c)) >= 0.
    {
        return n.dot(p - a).powi(2) / n2;
    }
    let edge = |a: DVec3, e: DVec3| {
        let l = e.length_squared();
        let t = if l == 0. {
            0.
        } else {
            ((p - a).dot(e) / l).clamp(0., 1.)
        };
        (p - a - t * e).length_squared()
    };
    edge(a, ab).min(edge(b, bc)).min(edge(c, ca))
}
