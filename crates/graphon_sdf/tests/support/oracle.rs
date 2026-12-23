//! Independent f64 exhaustive oracle. No BVH, voxel lookup or parity-ray code from the baker.
use glam::DVec3;
pub type Tri = [DVec3; 3];
pub fn triangles(v: &[[f32; 3]], f: &[[u32; 3]]) -> Vec<Tri> {
    f.iter()
        .map(|t| t.map(|i| DVec3::from_array(v[i as usize].map(f64::from))))
        .collect()
}
// Ericson's Voronoi-region algorithm in double precision (unlike the compute shader).
fn closest(p: DVec3, [a, b, c]: Tri) -> DVec3 {
    let ab = b - a;
    let ac = c - a;
    let ap = p - a;
    let d1 = ab.dot(ap);
    let d2 = ac.dot(ap);
    if d1 <= 0. && d2 <= 0. {
        return a;
    }
    let bp = p - b;
    let d3 = ab.dot(bp);
    let d4 = ac.dot(bp);
    if d3 >= 0. && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0. && d1 >= 0. && d3 <= 0. {
        return a + ab * (d1 / (d1 - d3));
    }
    let cp = p - c;
    let d5 = ab.dot(cp);
    let d6 = ac.dot(cp);
    if d6 >= 0. && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0. && d2 >= 0. && d6 <= 0. {
        return a + ac * (d2 / (d2 - d6));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0. && d4 >= d3 && d5 >= d6 {
        return b + (c - b) * ((d4 - d3) / ((d4 - d3) + (d5 - d6)));
    }
    a + (ab * vb + ac * vc) / (va + vb + vc)
}
pub struct Oracle {
    pub d: f64,
    pub n: DVec3,
    pub normal_unique: bool,
    pub nearest_faces: Vec<usize>,
}
pub fn sample(p: DVec3, tris: &[Tri], signed: bool) -> Oracle {
    let mut best = f64::INFINITY;
    let mut q = DVec3::ZERO;
    let mut solid = 0.0;
    let mut candidates = Vec::with_capacity(tris.len());
    let mut scale = p.abs().max_element().max(1.0);
    for &tri in tris {
        let hit = closest(p, tri);
        let dist = hit.distance(p);
        candidates.push((dist, hit));
        if dist < best {
            best = dist;
            q = hit;
        }
        for v in tri {
            scale = scale.max(v.abs().max_element());
        }
        if signed {
            let [a, b, c] = tri.map(|a| a - p);
            let numerator = a.dot(b.cross(c));
            let (la, lb, lc) = (a.length(), b.length(), c.length());
            let denom = la * lb * lc + a.dot(b) * lc + b.dot(c) * la + c.dot(a) * lb;
            solid += 2. * numerator.atan2(denom);
        }
    }
    let sign = if signed && solid.abs() > 2. * std::f64::consts::PI {
        -1.
    } else {
        1.
    };
    let tolerance = scale * f64::from(f32::EPSILON) * 16.;
    // A one-ULP positional difference may choose the opposite nearest triangle
    // on a medial plane. Only exclude actual competing normals in that window,
    // not every sample near an edge; all samples still test distance and sign.
    let unique = best > tolerance
        && candidates
            .iter()
            .all(|&(d, other)| d > best + tolerance || other.distance(q) < tolerance * 4.);
    let n = if best > 1.0e-10 {
        sign * (p - q) / best
    } else {
        DVec3::ZERO
    };
    Oracle {
        d: sign * best,
        n,
        normal_unique: unique,
        nearest_faces: candidates
            .iter()
            .enumerate()
            .filter_map(|(i, (d, _))| (*d <= best + tolerance).then_some(i))
            .collect(),
    }
}
