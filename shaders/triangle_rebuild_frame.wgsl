// Gather incident triangles independently per vertex. Position and UV inputs
// are immutable during this pass; each lane owns its normal/tangent output.
@group(0) @binding(0) var<storage, read_write> arena: array<vec4f>;
@group(0) @binding(1) var<storage, read> adjacency: array<u32>;
@group(0) @binding(2) var<uniform> job: vec4u;

fn source_uv(v: u32, uv_base: u32) -> vec2f {
    return bitcast<vec2f>(vec2u(adjacency[uv_base + v * 2u], adjacency[uv_base + v * 2u + 1u]));
}

fn safe_unit(v: vec3f, fallback: vec3f) -> vec3f {
    if all(abs(v) < vec3f(1e18)) && dot(v, v) > 1e-20 {
        return normalize(v);
    }
    return fallback;
}

@compute @workgroup_size(64)
fn cs_rebuild_frame(@builtin(global_invocation_id) id: vec3u,
                    @builtin(num_workgroups) grid: vec3u) {
    let v = id.x + id.y * grid.x * 64u;
    if v >= job.z { return; }
    let slot = job.x + v * 4u;
    let pair_base = job.z + 1u;
    let uv_base = pair_base + adjacency[job.z] * 2u;
    let p = arena[slot].xyz;
    let uv = source_uv(v, uv_base);
    let source_n = arena[slot + 1u];
    let source_t = arena[slot + 2u];
    var normal_sum = vec3f(0.0);
    var tangent_sum = vec3f(0.0);
    for (var i = adjacency[v]; i < adjacency[v + 1u]; i += 1u) {
        let j = adjacency[pair_base + i * 2u];
        let k = adjacency[pair_base + i * 2u + 1u];
        let a = arena[job.x + j * 4u].xyz - p;
        let b = arena[job.x + k * 4u].xyz - p;
        let face = cross(a, b);
        if all(abs(face) < vec3f(1e18)) {
            normal_sum += face;
        }
        let du = source_uv(j, uv_base) - uv;
        let dv = source_uv(k, uv_base) - uv;
        let det = du.x * dv.y - du.y * dv.x;
        if abs(det) > 1e-10 {
            let tangent = (a * dv.y - b * du.y) / det;
            if all(abs(tangent) < vec3f(1e18)) {
                tangent_sum += tangent;
            }
        }
    }
    var n = safe_unit(source_n.xyz, vec3f(0.0, 1.0, 0.0));
    if (job.w & 1u) != 0u {
        n = safe_unit(normal_sum, n);
        arena[slot + 1u] = vec4f(n, source_n.w);
    }
    if (job.w & 2u) != 0u {
        let fallback = source_t.xyz - n * dot(source_t.xyz, n);
        let t = tangent_sum - n * dot(tangent_sum, n);
        arena[slot + 2u] = vec4f(safe_unit(t, safe_unit(fallback, source_t.xyz)), source_t.w);
    }
}
