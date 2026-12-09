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
