// Scene-wide GPU vertex/triangle broadphase for deformable instances.
// Source particle positions never leave the GPU. Faces carry stable owner IDs.
// Each fixed substep rebuilds current peer geometry and the spatial hash.
struct BuildInfo { offset: u32, count: u32, owner_lo: u32, owner_hi: u32 };
struct QueryInfo {
    triangle_count: u32,
    hash_mask: u32,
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
@group(0) @binding(4) var<storage, read_write> hash_head: array<atomic<u32>>;
@group(0) @binding(5) var<storage, read_write> hash_next: array<u32>;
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
    hash_mask: u32,
    local_count: u32,
    owner_lo: u32,
    owner_hi: u32,
    query_radius: f32,
    contact_radius: f32,
    contact_stiffness: f32,
};
@group(0) @binding(9) var<storage, read> source_edges: array<vec2<u32>>;
@group(0) @binding(10) var<storage, read_write> scene_edges: array<SceneEdge>;
@group(0) @binding(11) var<storage, read_write> edge_hash_head: array<atomic<u32>>;
@group(0) @binding(12) var<storage, read_write> edge_hash_next: array<u32>;
@group(0) @binding(13) var<storage, read> local_edges: array<vec2<u32>>;
@group(0) @binding(14) var<uniform> edge_query: EdgeQueryInfo;

fn cell_hash(cell: vec3<i32>) -> u32 {
    let h = (bitcast<u32>(cell.x) * 73856093u)
          ^ (bitcast<u32>(cell.y) * 19349663u)
          ^ (bitcast<u32>(cell.z) * 83492791u);
    return h & query.hash_mask;
}
fn cell_size() -> f32 { return max(query.query_radius * 2.5, 0.06); }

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

@compute @workgroup_size(64)
fn clear_hash(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x <= query.hash_mask) { atomicStore(&hash_head[gid.x], 0xffffffffu); }
}

@compute @workgroup_size(64)
fn insert_faces(@builtin(global_invocation_id) gid: vec3<u32>) {
    let id = gid.x;
    if (id >= query.triangle_count) { return; }
    let f = scene_faces[id];
    if (f.owner.z == 0u) { hash_next[id] = 0xffffffffu; return; }
    let center = (f.a.xyz + f.b.xyz + f.c.xyz) / 3.0;
    let cell = vec3<i32>(floor(center / cell_size()));
    let old = atomicExchange(&hash_head[cell_hash(cell)], id);
    hash_next[id] = old;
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
fn extent(f: SceneTriangle, center: vec3<f32>) -> f32 {
    let d = max(abs(f.a.xyz - center), max(abs(f.b.xyz - center), abs(f.c.xyz - center)));
    return max(d.x, max(d.y, d.z));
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

fn collide_vertex_face(id: u32, face_id: u32, p: vec3<f32>) {
    let f = scene_faces[face_id];
    if (f.owner.z == 0u ||
        (f.owner.x == query.owner_lo && f.owner.y == query.owner_hi)) { return; }
    let lo = min(f.a.xyz, min(f.b.xyz, f.c.xyz));
    let hi = max(f.a.xyz, max(f.b.xyz, f.c.xyz));
    let gap = max(max(lo - p, p - hi), vec3<f32>(0.0));
    if (dot(gap, gap) > query.query_radius * query.query_radius) { return; }
    let close = closest_point(f.a.xyz, f.b.xyz, f.c.xyz, p);
    let delta = p - close;
    let d2 = dot(delta, delta);
    if (d2 <= 1.0e-14 || d2 >= query.contact_radius * query.contact_radius) { return; }
    let dist = sqrt(d2);
    let pen = query.contact_radius - dist;
    add_grad(id, -3.0 * query.contact_stiffness * pen * pen * delta / dist);
}

@compute @workgroup_size(64)
fn query_vertices(@builtin(global_invocation_id) gid: vec3<u32>) {
    let id = gid.x;
    if (id >= query.vertex_count || candidate[id].w > 0.5) { return; }
    let p = candidate[id].xyz;
    let base = vec3<i32>(floor(p / cell_size()));
    for (var z = -1; z <= 1; z++) {
        for (var y = -1; y <= 1; y++) {
            for (var x = -1; x <= 1; x++) {
                let cell = base + vec3<i32>(x, y, z);
                var index = atomicLoad(&hash_head[cell_hash(cell)]);
                var hops = 0u;
                while (index != 0xffffffffu && hops < query.triangle_count) {
                    hops++;
                    let f = scene_faces[index];
                    if (f.owner.z != 0u) {
                        let center = (f.a.xyz + f.b.xyz + f.c.xyz) / 3.0;
                        if (all(vec3<i32>(floor(center / cell_size())) == cell)) {
                            collide_vertex_face(id, index, p);
                        }
                    }
                    index = hash_next[index];
                }
            }
        }
    }
    // A centroid can lie outside the 27 cells while its face reaches inside.
    // The fallback is exact and only visits large triangles.
    for (var index = 0u; index < query.triangle_count; index++) {
        let f = scene_faces[index];
        if (f.owner.z == 0u) { continue; }
        let center = (f.a.xyz + f.b.xyz + f.c.xyz) / 3.0;
        if (extent(f, center) + query.query_radius <= cell_size()) { continue; }
        let cell = vec3<i32>(floor(center / cell_size()));
        if (any(abs(cell - base) > vec3<i32>(1))) {
            collide_vertex_face(id, index, p);
        }
    }
}

fn edge_cell_size() -> f32 { return max(edge_query.query_radius * 2.5, 0.06); }
fn edge_cell_hash(cell: vec3<i32>) -> u32 {
    let h = (bitcast<u32>(cell.x) * 73856093u)
          ^ (bitcast<u32>(cell.y) * 19349663u)
          ^ (bitcast<u32>(cell.z) * 83492791u);
    return h & edge_query.hash_mask;
}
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
@compute @workgroup_size(64)
fn clear_edge_hash(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x <= edge_query.hash_mask) {
        atomicStore(&edge_hash_head[gid.x], 0xffffffffu);
    }
}
@compute @workgroup_size(64)
fn insert_edges(@builtin(global_invocation_id) gid: vec3<u32>) {
    let id = gid.x;
    if (id >= edge_query.edge_count) { return; }
    let edge = scene_edges[id];
    if (edge.owner.z == 0u) {
        edge_hash_next[id] = 0xffffffffu;
        return;
    }
    let center = 0.5 * (edge.a.xyz + edge.b.xyz);
    let cell = vec3<i32>(floor(center / edge_cell_size()));
    let old = atomicExchange(&edge_hash_head[edge_cell_hash(cell)], id);
    edge_hash_next[id] = old;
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
fn edge_extent(edge: SceneEdge) -> f32 {
    let d = 0.5 * abs(edge.a.xyz - edge.b.xyz);
    return max(d.x, max(d.y, d.z));
}
fn evaluate_edge(id: u32, other_id: u32, e: vec2<u32>,
                 p: vec3<f32>, q: vec3<f32>) {
    let other = scene_edges[other_id];
    if (other.owner.z == 0u ||
        (other.owner.x == edge_query.owner_lo && other.owner.y == edge_query.owner_hi)) {
        return;
    }
    let lo0 = min(p, q); let hi0 = max(p, q);
    let lo1 = min(other.a.xyz, other.b.xyz);
    let hi1 = max(other.a.xyz, other.b.xyz);
    let gap = max(max(lo0 - hi1, lo1 - hi0), vec3<f32>(0.0));
    if (dot(gap, gap) > edge_query.query_radius * edge_query.query_radius) { return; }
    let st = seg_closest(p, q, other.a.xyz, other.b.xyz);
    let c0 = mix(p, q, st.x);
    let c1 = mix(other.a.xyz, other.b.xyz, st.y);
    let delta = c0 - c1;
    let d2 = dot(delta, delta);
    if (d2 <= 1.0e-14 || d2 >= edge_query.contact_radius * edge_query.contact_radius) {
        return;
    }
    let dist = sqrt(d2);
    let pen = edge_query.contact_radius - dist;
    let force = -1.5 * edge_query.contact_stiffness * pen * pen * (delta / dist);
    if (candidate[e.x].w <= 0.5) { add_grad(e.x, (1.0 - st.x) * force); }
    if (candidate[e.y].w <= 0.5) { add_grad(e.y, st.x * force); }
}

@compute @workgroup_size(64)
fn query_local_edges(@builtin(global_invocation_id) gid: vec3<u32>) {
    let id = gid.x;
    if (id >= edge_query.local_count) { return; }
    let e = local_edges[id];
    if (e.x == 0xffffffffu || e.y == 0xffffffffu ||
        e.x >= arrayLength(&candidate) || e.y >= arrayLength(&candidate)) {
        return;
    }
    if (candidate[e.x].w > 0.5 && candidate[e.y].w > 0.5) { return; }
    let p = candidate[e.x].xyz;
    let q = candidate[e.y].xyz;
    let mid = 0.5 * (p + q);
    let cell = vec3<i32>(floor(mid / edge_cell_size()));
    for (var z = -1; z <= 1; z++) {
        for (var y = -1; y <= 1; y++) {
            for (var x = -1; x <= 1; x++) {
                let target_cell = cell + vec3<i32>(x, y, z);
                var other_id = atomicLoad(&edge_hash_head[edge_cell_hash(target_cell)]);
                var hops = 0u;
                while (other_id != 0xffffffffu && hops < edge_query.edge_count) {
                    hops++;
                    let other = scene_edges[other_id];
                    if (other.owner.z != 0u) {
                        let center = 0.5 * (other.a.xyz + other.b.xyz);
                        if (all(vec3<i32>(floor(center / edge_cell_size())) == target_cell)) {
                            evaluate_edge(id, other_id, e, p, q);
                        }
                    }
                    other_id = edge_hash_next[other_id];
                }
            }
        }
    }
    let extent_local = 0.5 * max(
        abs(p.x - q.x), max(abs(p.y - q.y), abs(p.z - q.z))
    );
    for (var other_id = 0u; other_id < edge_query.edge_count; other_id++) {
        let other = scene_edges[other_id];
        if (other.owner.z == 0u) { continue; }
        if (extent_local + edge_extent(other) + edge_query.query_radius <= edge_cell_size()) {
            continue;
        }
        let center = 0.5 * (other.a.xyz + other.b.xyz);
        let other_cell = vec3<i32>(floor(center / edge_cell_size()));
        if (any(abs(other_cell - cell) > vec3<i32>(1))) {
            evaluate_edge(id, other_id, e, p, q);
        }
    }
}
