// Scene-wide GPU vertex/triangle broadphase for deformable instances.
// Source particle positions never leave the GPU. Faces carry stable owner IDs.
// Exact stackless AABB hierarchy, refitted once per owner solver call.
struct BuildInfo { offset: u32, count: u32, owner_lo: u32, owner_hi: u32 };
struct QueryInfo {
    triangle_count: u32,
    leaf_count: u32,
    vertex_count: u32,
    owner_lo: u32,
    owner_hi: u32,
    query_radius: f32,
    contact_radius: f32,
    contact_stiffness: f32,
};
struct SceneTriangle {
    a: vec4<f32>,
    b: vec4<f32>,
    c: vec4<f32>,
    owner: vec4<u32>,
};
@group(0) @binding(0) var<uniform> build: BuildInfo;
@group(0) @binding(1) var<storage, read> source_pos: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read> source_faces: array<vec4<u32>>;
@group(0) @binding(3) var<storage, read_write> scene_faces: array<SceneTriangle>;
@group(0) @binding(4) var<storage, read_write> face_bounds: array<Bounds>;
@group(0) @binding(6) var<uniform> query: QueryInfo;
@group(0) @binding(7) var<storage, read_write> candidate: array<vec4<f32>>;
@group(0) @binding(8) var<storage, read_write> grad_u32: array<atomic<u32>>;
struct SceneEdge {
    a: vec4<f32>,
    b: vec4<f32>,
    owner: vec4<u32>,
};
struct EdgeQueryInfo {
    edge_count: u32,
    leaf_count: u32,
    local_count: u32,
    owner_lo: u32,
    owner_hi: u32,
    query_radius: f32,
    contact_radius: f32,
    contact_stiffness: f32,
};
@group(0) @binding(9) var<storage, read> source_edges: array<vec2<u32>>;
@group(0) @binding(10) var<storage, read_write> scene_edges: array<SceneEdge>;
@group(0) @binding(11) var<storage, read_write> edge_bounds: array<Bounds>;
@group(0) @binding(13) var<storage, read> local_edges: array<vec2<u32>>;
@group(0) @binding(14) var<uniform> edge_query: EdgeQueryInfo;
@group(0) @binding(15) var<storage, read> active_counts: array<u32>;

const LEAF_SIZE: u32 = 8u;
struct Bounds { lo: vec3<f32>, owner_lo: u32, hi: vec3<f32>, owner_hi: u32 };
fn overlap(lo0: vec3<f32>, hi0: vec3<f32>, lo1: vec3<f32>, hi1: vec3<f32>, radius: f32) -> bool {
    if (any(lo1 > hi1)) { return false; }
    let gap = max(max(lo0 - hi1, lo1 - hi0), vec3<f32>(0.0));
    return dot(gap, gap) <= radius * radius;
}
// Stackless DFS: ascend from right children, then visit the right sibling.
fn next_node(n: u32) -> u32 {
    var node = n;
    while (node > 1u && (node & 1u) != 0u) { node >>= 1u; }
    if (node == 1u) { return 0u; }
    return node + 1u;
}

@compute @workgroup_size(64)
fn expand_faces(@builtin(global_invocation_id) gid: vec3<u32>) {
    let id = gid.x;
    if (id >= build.count) { return; }
    let indices = source_faces[id];
    let valid = indices.w == 0u
        && indices.x < arrayLength(&source_pos)
        && indices.y < arrayLength(&source_pos)
        && indices.z < arrayLength(&source_pos);
    if (!valid) {
        scene_faces[build.offset + id] = SceneTriangle(
            vec4<f32>(0.0), vec4<f32>(0.0), vec4<f32>(0.0),
            vec4<u32>(build.owner_lo, build.owner_hi, 0u, 0u)
        );
        return;
    }
    scene_faces[build.offset + id] = SceneTriangle(
        source_pos[indices.x], source_pos[indices.y], source_pos[indices.z],
        vec4<u32>(build.owner_lo, build.owner_hi, 1u, 0u)
    );
}

// Each node independently reduces the primitives covered by its implicit
// subtree. No cross-workgroup barrier, hash collision or overflow list.
@compute @workgroup_size(64)
fn refit_faces(@builtin(global_invocation_id) gid: vec3<u32>) {
    let node = gid.x + 1u;
    let leaves = query.leaf_count;
    if (node >= 2u * leaves) { return; }
    let depth = firstLeadingBit(node);
    let span = leaves >> depth;
    let first = (node - (1u << depth)) * span * LEAF_SIZE;
    let end = min(first + span * LEAF_SIZE, query.triangle_count);
    var lo = vec3<f32>(3.402823e38);
    var hi = vec3<f32>(-3.402823e38);
    var owner = vec2<u32>(0u);
    var seen = false;
    for (var i = first; i < end; i++) {
        let f = scene_faces[i];
        if (f.owner.z != 0u) {
            if (!seen) { owner = f.owner.xy; seen = true; }
            else if (any(owner != f.owner.xy)) { owner = vec2<u32>(0u); }
            lo = min(lo, min(f.a.xyz, min(f.b.xyz, f.c.xyz)));
            hi = max(hi, max(f.a.xyz, max(f.b.xyz, f.c.xyz)));
        }
    }
    face_bounds[node] = Bounds(lo, owner.x, hi, owner.y);
}

fn closest_point(a: vec3<f32>, b: vec3<f32>, c: vec3<f32>, p: vec3<f32>) -> vec3<f32> {
    let ab = b - a; let ac = c - a; let ap = p - a;
    let d1 = dot(ab, ap); let d2 = dot(ac, ap);
    if (d1 <= 0.0 && d2 <= 0.0) { return a; }
    let bp = p - b; let d3 = dot(ab, bp); let d4 = dot(ac, bp);
    if (d3 >= 0.0 && d4 <= d3) { return b; }
    let vc = d1 * d4 - d3 * d2;
    if (vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0) { return a + (d1 / (d1 - d3)) * ab; }
    let cp = p - c; let d5 = dot(ab, cp); let d6 = dot(ac, cp);
    if (d6 >= 0.0 && d5 <= d6) { return c; }
    let vb = d5 * d2 - d1 * d6;
    if (vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0) { return a + (d2 / (d2 - d6)) * ac; }
    let va = d3 * d6 - d5 * d4;
    if (va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0) {
        return b + ((d4 - d3) / ((d4 - d3) + (d5 - d6))) * (c - b);
    }
    let denom = 1.0 / max(va + vb + vc, 1.0e-12);
    return a + (vb * denom) * ab + (vc * denom) * ac;
}
fn add_grad(idx: u32, delta: vec3<f32>) {
    let base = idx * 4u;
    let value = array<f32, 3>(delta.x, delta.y, delta.z);
    for (var c = 0u; c < 3u; c++) {
        if (value[c] == 0.0) { continue; }
        var old = atomicLoad(&grad_u32[base + c]);
        loop {
            let next = bitcast<u32>(bitcast<f32>(old) + value[c]);
            let result = atomicCompareExchangeWeak(&grad_u32[base + c], old, next);
            if (result.exchanged) { break; }
            old = result.old_value;
        }
    }
}

fn vertex_force(f: SceneTriangle, p: vec3<f32>) -> vec3<f32> {
    if (f.owner.z == 0u ||
        (f.owner.x == query.owner_lo && f.owner.y == query.owner_hi)) { return vec3<f32>(0.0); }
    let lo = min(f.a.xyz, min(f.b.xyz, f.c.xyz));
    let hi = max(f.a.xyz, max(f.b.xyz, f.c.xyz));
    if (!overlap(p, p, lo, hi, query.contact_radius)) { return vec3<f32>(0.0); }
    let close = closest_point(f.a.xyz, f.b.xyz, f.c.xyz, p);
    let delta = p - close;
    let d2 = dot(delta, delta);
    if (d2 <= 1.0e-14 || d2 >= query.contact_radius * query.contact_radius) { return vec3<f32>(0.0); }
    let dist = sqrt(d2);
    let pen = query.contact_radius - dist;
    return -3.0 * query.contact_stiffness * pen * pen * delta / dist;
}

fn query_vertex(id: u32) {
    if (id >= min(query.vertex_count,active_counts[0]) || candidate[id].w > 0.5) { return; }
    let p = candidate[id].xyz;
    var total = vec3<f32>(0.0);
    var node = 1u;
    let leaves = query.leaf_count;
    while (node != 0u) {
        let b = face_bounds[node];
        if (!((b.owner_lo | b.owner_hi) != 0u && b.owner_lo == query.owner_lo && b.owner_hi == query.owner_hi) && overlap(p, p, b.lo, b.hi, query.contact_radius)) {
            if (node < leaves) { node *= 2u; continue; }
            let start = (node - leaves) * LEAF_SIZE;
            let end = min(start + LEAF_SIZE, query.triangle_count);
            for (var i = start; i < end; i++) { total += vertex_force(scene_faces[i], p); }
        }
        node = next_node(node);
    }
    add_grad(id, total);
}

@compute @workgroup_size(64)
fn query_vertices(@builtin(global_invocation_id) gid: vec3<u32>) { query_vertex(gid.x); }


@compute @workgroup_size(64)
fn expand_edges(@builtin(global_invocation_id) gid: vec3<u32>) {
    let id = gid.x;
    if (id >= build.count) { return; }
    let indices = source_edges[id];
    let valid = indices.x != 0xffffffffu && indices.y != 0xffffffffu
        && indices.x < arrayLength(&source_pos)
        && indices.y < arrayLength(&source_pos);
    if (!valid) {
        scene_edges[build.offset + id] = SceneEdge(
            vec4<f32>(0.0), vec4<f32>(0.0),
            vec4<u32>(build.owner_lo, build.owner_hi, 0u, 0u)
        );
        return;
    }
    scene_edges[build.offset + id] = SceneEdge(
        source_pos[indices.x], source_pos[indices.y],
        vec4<u32>(build.owner_lo, build.owner_hi, 1u, 0u)
    );
}
// Each node independently reduces the primitives covered by its implicit
// subtree. No cross-workgroup barrier, hash collision or overflow list.
@compute @workgroup_size(64)
fn refit_edges(@builtin(global_invocation_id) gid: vec3<u32>) {
    let node = gid.x + 1u;
    let leaves = edge_query.leaf_count;
    if (node >= 2u * leaves) { return; }
    let depth = firstLeadingBit(node);
    let span = leaves >> depth;
    let first = (node - (1u << depth)) * span * LEAF_SIZE;
    let end = min(first + span * LEAF_SIZE, edge_query.edge_count);
    var lo = vec3<f32>(3.402823e38);
    var hi = vec3<f32>(-3.402823e38);
    var owner = vec2<u32>(0u);
    var seen = false;
    for (var i = first; i < end; i++) {
        let f = scene_edges[i];
        if (f.owner.z != 0u) {
            if (!seen) { owner = f.owner.xy; seen = true; }
            else if (any(owner != f.owner.xy)) { owner = vec2<u32>(0u); }
            lo = min(lo, min(f.a.xyz, f.b.xyz));
            hi = max(hi, max(f.a.xyz, f.b.xyz));
        }
    }
    edge_bounds[node] = Bounds(lo, owner.x, hi, owner.y);
}

fn seg_closest(p1: vec3<f32>, q1: vec3<f32>, p2: vec3<f32>, q2: vec3<f32>) -> vec2<f32> {
    let d1 = q1 - p1; let d2 = q2 - p2; let r = p1 - p2;
    let a = dot(d1, d1); let e = dot(d2, d2); let f = dot(d2, r);
    var s = 0.0; var t = 0.0;
    if (a <= 1.0e-12 && e <= 1.0e-12) { return vec2<f32>(0.0, 0.0); }
    if (a <= 1.0e-12) { t = clamp(f / e, 0.0, 1.0); }
    else {
        let c = dot(d1, r);
        if (e <= 1.0e-12) { s = clamp(-c / a, 0.0, 1.0); }
        else {
            let b = dot(d1, d2);
            let denom = a * e - b * b;
            if (denom > 1.0e-12) { s = clamp((b * f - c * e) / denom, 0.0, 1.0); }
            t = (b * s + f) / e;
            if (t < 0.0) { t = 0.0; s = clamp(-c / a, 0.0, 1.0); }
            else if (t > 1.0) { t = 1.0; s = clamp((b - c) / a, 0.0, 1.0); }
        }
    }
    return vec2<f32>(s, t);
}
fn query_edge(id: u32) {
    if (id >= min(edge_query.local_count,active_counts[2])) { return; }
    let e = local_edges[id];
    if (any(e >= vec2<u32>(min(arrayLength(&candidate),active_counts[0])))) { return; }
    let movable0 = candidate[e.x].w <= 0.5;
    let movable1 = candidate[e.y].w <= 0.5;
    if (!movable0 && !movable1) { return; }
    let p = candidate[e.x].xyz;
    let q = candidate[e.y].xyz;
    let lo = min(p,q);
    let hi = max(p,q);
    let leaves = edge_query.leaf_count;
    var node = 1u;
    var g0 = vec3<f32>(0.0);
    var g1 = vec3<f32>(0.0);
    while (node != 0u) {
        let b = edge_bounds[node];
        if (!((b.owner_lo | b.owner_hi) != 0u && b.owner_lo == edge_query.owner_lo && b.owner_hi == edge_query.owner_hi) && overlap(lo, hi, b.lo, b.hi, edge_query.contact_radius)) {
            if (node < leaves) { node *= 2u; continue; }
            let start = (node - leaves) * LEAF_SIZE;
            let end = min(start + LEAF_SIZE, edge_query.edge_count);
            for (var i = start; i < end; i++) {
                let other = scene_edges[i];
                if (other.owner.z == 0u ||
                    (other.owner.x == edge_query.owner_lo && other.owner.y == edge_query.owner_hi)) { continue; }
                if (!overlap(lo, hi, min(other.a.xyz, other.b.xyz), max(other.a.xyz, other.b.xyz), edge_query.contact_radius)) { continue; }
                let st = seg_closest(p, q, other.a.xyz, other.b.xyz);
                let delta = mix(p, q, st.x) - mix(other.a.xyz, other.b.xyz, st.y);
                let d2 = dot(delta, delta);
                if (d2 <= 1.0e-14 || d2 >= edge_query.contact_radius * edge_query.contact_radius) { continue; }
                let dist = sqrt(d2);
                let pen = edge_query.contact_radius - dist;
                let force = -1.5 * edge_query.contact_stiffness * pen * pen * (delta / dist);
                g0 += (1.0 - st.x) * force;
                g1 += st.x * force;
            }
        }
        node = next_node(node);
    }
    if (movable0) { add_grad(e.x, g0); }
    if (movable1) { add_grad(e.y, g1); }
}

@compute @workgroup_size(64)
fn query_local_edges(@builtin(global_invocation_id) gid: vec3<u32>) { query_edge(gid.x); }

// Both domains have independent traversal; only gradient accumulation is
// shared, through atomic additions. No intermediate global barrier needed.
@compute @workgroup_size(64)
fn query_peer_contacts(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.y == 0u) { query_vertex(gid.x); } else { query_edge(gid.x); }
}
