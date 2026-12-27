//! Exact separating-axis test on f32 inputs promoted to f64. Legal shared mesh
//! edges/vertices are not intersections; coplanar overlaps are ambiguous.
use super::Triangle;
use glam::{DVec3, Vec3};
fn sat(a: [DVec3; 3], b: [DVec3; 3]) -> bool {
    let edge = |t: [DVec3; 3]| [t[1] - t[0], t[2] - t[1], t[0] - t[2]];
    let ea = edge(a);
    let eb = edge(b);
    let na = ea[0].cross(ea[1]);
    let nb = eb[0].cross(eb[1]);
    let separates = |axis: DVec3| {
        let p = a.map(|v| axis.dot(v - a[0]));
        let q = b.map(|v| axis.dot(v - a[0]));
        f64::max(p[0], p[1]).max(p[2]) < q[0].min(q[1]).min(q[2])
            || f64::max(q[0], q[1]).max(q[2]) < p[0].min(p[1]).min(p[2])
    };
    if separates(na) || separates(nb) {
        return false;
    }
    for e in ea {
        if separates(na.cross(e)) {
            return false;
        }
        for f in eb {
            if separates(e.cross(f)) {
                return false;
            }
        }
    }
    !eb.into_iter().any(|e| separates(nb.cross(e)))
}
pub(super) fn overlaps(a: &Triangle, b: &Triangle) -> bool {
    let a = a.map(|p| Vec3::from_array(p).as_dvec3());
    let b = b.map(|p| Vec3::from_array(p).as_dvec3());
    let shared = a.iter().filter(|v| b.contains(v)).count();
    match shared {
        3 => true,
        2 => {
            let mut sh = a.iter().copied().filter(|v| b.contains(v));
            let x = sh.next().unwrap();
            let e = sh.next().unwrap() - x;
            let u = *a.iter().find(|v| !b.contains(v)).unwrap() - x;
            let v = *b.iter().find(|v| !a.contains(v)).unwrap() - x;
            let n = e.cross(u);
            n.dot(v) == 0. && n.dot(e.cross(v)) > 0.
        }
        1 => {
            let i = a.iter().position(|v| b.contains(v)).unwrap();
            let j = b.iter().position(|v| a.contains(v)).unwrap();
            let opposite =
                |v: [DVec3; 3], idx| [v[(idx + 1) % 3], v[(idx + 2) % 3], v[(idx + 2) % 3]];
            sat(opposite(a, i), b) || sat(a, opposite(b, j))
        }
        _ => sat(a, b),
    }
}
