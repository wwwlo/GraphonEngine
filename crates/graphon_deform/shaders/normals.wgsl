// ============================================================================
// GPU Smooth Vertex Normals + Tangent Frame Reconstruction.
//
// Upstream normals pass:
// wrong-nebula/tinyNeDO d191873e9884e951caafde9fc64914d63d9a00c0
// Apache-2.0. Modified for GraphonEngine:
//   * UV-derived tangents and handedness
//   * one shared fixed-point atomic accumulation buffer
// ============================================================================

struct NormParams {
    num_verts: u32,
    num_faces: u32,
    _pad0: u32,
    _pad1: u32,
};

@group(0) @binding(0) var<uniform> np: NormParams;
@group(0) @binding(1) var<storage, read> n_pos: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read> n_faces: array<vec4<u32>>;
@group(0) @binding(3) var<storage, read> n_uv: array<vec2<f32>>;
@group(0) @binding(4) var<storage, read_write> frame_acc: array<atomic<i32>>;
@group(0) @binding(5) var<storage, read_write> n_out: array<vec4<f32>>;
@group(0) @binding(6) var<storage, read_write> t_out: array<vec4<f32>>;

const FRAME_SCALE: f32 = 32768.0;
const FRAME_STRIDE: u32 = 12u;

fn safe_normalize(v: vec3<f32>, fallback: vec3<f32>) -> vec3<f32> {
    let len2 = dot(v, v);
    if (len2 <= 1.0e-20) {
        return fallback;
    }
    return v * inverseSqrt(len2);
}

fn add_vec3(base: u32, slot: u32, value: vec3<f32>) {
    atomicAdd(&frame_acc[base + slot + 0u], i32(round(value.x * FRAME_SCALE)));
    atomicAdd(&frame_acc[base + slot + 1u], i32(round(value.y * FRAME_SCALE)));
    atomicAdd(&frame_acc[base + slot + 2u], i32(round(value.z * FRAME_SCALE)));
}

@compute @workgroup_size(64)
fn clear_normals(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= np.num_verts) { return; }
    let base = i * FRAME_STRIDE;
    for (var lane: u32 = 0u; lane < FRAME_STRIDE; lane++) {
        atomicStore(&frame_acc[base + lane], 0);
    }
}

@compute @workgroup_size(64)
fn accum_normals(@builtin(global_invocation_id) gid: vec3<u32>) {
    let fi = gid.x;
    if (fi >= np.num_faces) { return; }
    let f = n_faces[fi];
    if (f.w != 0u) { return; }

    let p0 = n_pos[f.x].xyz;
    let p1 = n_pos[f.y].xyz;
    let p2 = n_pos[f.z].xyz;
    let e1 = p1 - p0;
    let e2 = p2 - p0;
    let cr = cross(e1, e2);
    let cr_len2 = dot(cr, cr);
    if (cr_len2 <= 1.0e-20) { return; }
    let normal = cr * inverseSqrt(cr_len2);

    var tangent = vec3<f32>(0.0);
    var bitangent = vec3<f32>(0.0);
    let uv0 = n_uv[f.x];
    let uv1 = n_uv[f.y];
    let uv2 = n_uv[f.z];
    let duv1 = uv1 - uv0;
    let duv2 = uv2 - uv0;
    let det = duv1.x * duv2.y - duv1.y * duv2.x;
    if (abs(det) > 1.0e-10) {
        let inv_det = 1.0 / det;
        tangent = safe_normalize(
            (e1 * duv2.y - e2 * duv1.y) * inv_det,
            vec3<f32>(0.0)
        );
        bitangent = safe_normalize(
            (e2 * duv1.x - e1 * duv2.x) * inv_det,
            vec3<f32>(0.0)
        );
    }

    let b0 = f.x * FRAME_STRIDE;
    let b1 = f.y * FRAME_STRIDE;
    let b2 = f.z * FRAME_STRIDE;
    add_vec3(b0, 0u, normal);
    add_vec3(b1, 0u, normal);
    add_vec3(b2, 0u, normal);
    if (dot(tangent, tangent) > 0.0) {
        add_vec3(b0, 4u, tangent);
        add_vec3(b1, 4u, tangent);
        add_vec3(b2, 4u, tangent);
    }
    if (dot(bitangent, bitangent) > 0.0) {
        add_vec3(b0, 8u, bitangent);
        add_vec3(b1, 8u, bitangent);
        add_vec3(b2, 8u, bitangent);
    }
}

fn load_vec3(base: u32, slot: u32) -> vec3<f32> {
    return vec3<f32>(
        f32(atomicLoad(&frame_acc[base + slot + 0u])),
        f32(atomicLoad(&frame_acc[base + slot + 1u])),
        f32(atomicLoad(&frame_acc[base + slot + 2u]))
    );
}

@compute @workgroup_size(64)
fn finalize_normals(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= np.num_verts) { return; }
    let base = i * FRAME_STRIDE;

    let raw_n = load_vec3(base, 0u);
    let n = safe_normalize(raw_n, vec3<f32>(0.0, 1.0, 0.0));

    let raw_t = load_vec3(base, 4u);
    var tangent = raw_t - n * dot(n, raw_t);
    if (dot(tangent, tangent) <= 1.0e-20) {
        let ref_axis = select(
            vec3<f32>(1.0, 0.0, 0.0),
            vec3<f32>(0.0, 1.0, 0.0),
            abs(n.y) < 0.95
        );
        tangent = cross(ref_axis, n);
    }
    tangent = safe_normalize(tangent, vec3<f32>(1.0, 0.0, 0.0));

    let raw_b = load_vec3(base, 8u);
    var handedness = 1.0;
    if (dot(raw_b, raw_b) > 1.0e-20 && dot(cross(n, tangent), raw_b) < 0.0) {
        handedness = -1.0;
    }

    n_out[i] = vec4<f32>(n, 0.0);
    t_out[i] = vec4<f32>(tangent, handedness);
}
