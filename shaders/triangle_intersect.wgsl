fn rt_box_entry(ro: vec3f, rd: vec3f, lo: vec3f, hi: vec3f, t_min: f32, limit: f32) -> f32 {
    var near_t = t_min;
    var far_t = limit;
    for (var a = 0u; a < 3u; a += 1u) {
        if (rd[a] == 0.0) {
            if (ro[a] < lo[a] || ro[a] > hi[a]) { return -1.0; }
        } else {
            let t0 = (lo[a] - ro[a]) / rd[a];
            let t1 = (hi[a] - ro[a]) / rd[a];
            near_t = max(near_t, min(t0,t1));
            far_t = min(far_t, max(t0,t1));
            if (near_t > far_t) { return -1.0; }
        }
    }
    return select(-1.0,near_t,far_t >= near_t);
}

// Dominant-axis shear (Woop/Benthin/Wald). Both triangles sharing an edge
// evaluate the same projected edge with opposite signs. Canonical operand
// order also avoids asymmetry if a backend contracts multiply/subtract.
fn rt_edge(a: vec2f, b: vec2f) -> f32 {
    if (a.x < b.x || (a.x == b.x && a.y <= b.y)) {
        return a.x*b.y-a.y*b.x;
    }
    return -(b.x*a.y-b.y*a.x);
}

// t, u, v; transformed direction deliberately remains unnormalized.
fn rt_triangle(ro: vec3f, rd: vec3f, a: vec3f, b: vec3f, c: vec3f, t_min: f32, limit: f32) -> vec3f {
    let d = abs(rd);
    var kz = 0u;
    if (d.y > d.x) { kz = 1u; }
    if (d.z > d[kz]) { kz = 2u; }
    if (rd[kz] == 0.0) { return vec3f(-1.0); }
    var kx = (kz+1u)%3u;
    var ky = (kx+1u)%3u;
    if (rd[kz] < 0.0) {
        let swap = kx;
        kx = ky;
        ky = swap;
    }
    let sx = rd[kx]/rd[kz];
    let sy = rd[ky]/rd[kz];
    let pa = a-ro;
    let pb = b-ro;
    let pc = c-ro;
    let ap = vec2f(pa[kx]-sx*pa[kz],pa[ky]-sy*pa[kz]);
    let bp = vec2f(pb[kx]-sx*pb[kz],pb[ky]-sy*pb[kz]);
    let cp = vec2f(pc[kx]-sx*pc[kz],pc[ky]-sy*pc[kz]);
    let wa = rt_edge(bp,cp);
    let wb = rt_edge(cp,ap);
    let wc = rt_edge(ap,bp);
    if ((min(wa,min(wb,wc)) < 0.0) && (max(wa,max(wb,wc)) > 0.0)) {
        return vec3f(-1.0);
    }
    let det = wa+wb+wc;
    if (det == 0.0) { return vec3f(-1.0); }
    let bary = vec3f(wa,wb,wc)/det;
    let t = dot(bary,vec3f(pa[kz],pb[kz],pc[kz]))/rd[kz];
    if (!(t > t_min && t < limit)) { return vec3f(-1.0); }
    return vec3f(t,bary.y,bary.z);
}
