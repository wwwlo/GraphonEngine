// ============================================================================
// Coarse-to-Fine GPU Visual Upsampler.
//
// Upstream: wrong-nebula/tinyNeDO d191873e9884e951caafde9fc64914d63d9a00c0
// Apache-2.0. Modified for GraphonEngine:
//   * arbitrary imported render meshes via PreparedRenderMesh
//   * robust local-frame fallback for degenerate deformed cage triangles
//   * output buffers are renderer-consumable and reconstructed outside solver
// ============================================================================

struct UpsampleParams {
    num_fine_verts: u32,
    num_splats: u32,
    _pad0: u32,
    _pad1: u32,
};

struct CageBinding {
    idx: vec4<u32>,
    w: vec4<f32>,
    offset: vec4<f32>,
};

@group(0) @binding(0) var<uniform> up: UpsampleParams;
@group(0) @binding(1) var<storage, read> coarse_pos: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read> bindings: array<CageBinding>;
@group(0) @binding(3) var<storage, read_write> fine_pos: array<vec4<f32>>;
@group(0) @binding(4) var<storage, read_write> fine_normal: array<vec4<f32>>;

fn safe_normalize(v: vec3<f32>, fallback: vec3<f32>) -> vec3<f32> {
    let len2 = dot(v, v);
    if (len2 <= 1.0e-20) {
        return fallback;
    }
    return v * inverseSqrt(len2);
}

@compute @workgroup_size(64)
fn upsample_render_mesh(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= up.num_fine_verts) { return; }

    let b = bindings[i];
    let p0 = coarse_pos[b.idx.x].xyz;
    let p1 = coarse_pos[b.idx.y].xyz;
    let p2 = coarse_pos[b.idx.z].xyz;
    let p3 = coarse_pos[b.idx.w].xyz;

    let e1 = p1 - p0;
    let e2 = p2 - p0;
    let t1 = safe_normalize(e1, vec3<f32>(1.0, 0.0, 0.0));
    var n = safe_normalize(cross(e1, e2), vec3<f32>(0.0, 1.0, 0.0));
    var t2 = cross(n, t1);
    if (dot(t2, t2) <= 1.0e-20) {
        let ref_axis = select(
            vec3<f32>(0.0, 0.0, 1.0),
            vec3<f32>(0.0, 1.0, 0.0),
            abs(t1.y) < 0.95
        );
        t2 = safe_normalize(cross(ref_axis, t1), vec3<f32>(0.0, 0.0, 1.0));
        n = safe_normalize(cross(t1, t2), n);
    } else {
        t2 = normalize(t2);
    }

    let base_p =
        b.w.x * p0 +
        b.w.y * p1 +
        b.w.z * p2 +
        b.w.w * p3;
    let displaced =
        base_p +
        b.offset.x * t1 +
        b.offset.y * t2 +
        b.offset.z * n;

    fine_pos[i] = vec4<f32>(displaced, 1.0);
    fine_normal[i] = vec4<f32>(n, 0.0);
}
