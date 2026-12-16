// Optional GPU meshlet culling stage; consumers supply GPU-generated
// (meshlet, Object) candidates, never a CPU visible-object list.
// Result is a compact GPU list. The existing instanced-mesh draw path is
// the fail-open fallback when capacity is insufficient.
#import "objects.wgsl"

struct Meshlet {
    ranges: vec4u,
    sphere: vec4f,
    cone: vec4f,
    metadata: vec4u,
};
struct Candidate {
    meshlet_index: u32,
    object_index: u32,
};
struct MeshletCullParams {
    frustum: array<vec4f, 6>,
    camera_position: vec4f,
    // input candidate count, visible output capacity, flags, reserved.
    sizes: vec4u,
};
@group(0) @binding(0) var<storage, read> candidates: array<Candidate>;
@group(0) @binding(1) var<storage, read> meshlets: array<Meshlet>;
@group(0) @binding(2) var<storage, read> objects: array<Object>;
@group(0) @binding(3) var<storage, read_write> visible: array<Candidate>;
// counters[0] visible; counters[1] overflow (GPU readback is optional).
@group(0) @binding(4) var<storage, read_write> counters: array<atomic<u32>>;
@group(0) @binding(5) var<uniform> cfg: MeshletCullParams;

fn visible_in_frustum(center: vec3f, radius: f32) -> bool {
    for (var i = 0u; i < 6u; i += 1u) {
        let p = cfg.frustum[i];
        // Non-unit frustum planes remain conservative.
        if (dot(p.xyz, center) + p.w < -radius * length(p.xyz)) {
            return false;
        }
    }
    return true;
}

fn safely_backfacing(
    m: Meshlet, center: vec3f, radius: f32,
    c0: vec3f, c1: vec3f, c2: vec3f,
) -> bool {
    // Two-sided foliage and divergent-normal clusters are never cone-culled.
    if (m.cone.w <= 0.0 || (m.metadata.z & 3u) != 0u) {
        return false;
    }
    // Cone transformation is safe only for near-uniform, orthogonal model
    // matrices. Otherwise skip backface rejection; frustum is still valid.
    let s0 = length(c0);
    let s1 = length(c1);
    let s2 = length(c2);
    let scale = max(max(s0, s1), s2);
    if (scale <= 1e-8 ||
        abs(s0 - s1) > scale * 0.001 ||
        abs(s1 - s2) > scale * 0.001) {
        return false;
    }
    let a0 = c0 / s0;
    let a1 = c1 / s1;
    let a2 = c2 / s2;
    if (abs(dot(a0, a1)) > 0.001 ||
        abs(dot(a0, a2)) > 0.001 ||
        abs(dot(a1, a2)) > 0.001 ||
        dot(cross(a0, a1), a2) < 0.99) {
        // Negative-determinant transforms reverse winding.
        return false;
    }
    let eye = cfg.camera_position.xyz - center;
    if (dot(eye, eye) <= 4.0 * radius * radius) {
        return false;
    }
    let n = normalize(a0 * m.cone.x + a1 * m.cone.y + a2 * m.cone.z);
    let view = normalize(eye);
    // For normals within half-angle alpha of n, all triangles face away
    // only when dot(n,view) < -sin(alpha). The margin avoids edge flicker.
    let sin_alpha = sqrt(max(1.0 - m.cone.w * m.cone.w, 0.0));
    // Account for different view directions across the meshlet sphere.
    return dot(n, view) < -sin_alpha - 2.0 * radius / length(eye) - 0.01;
}

@compute @workgroup_size(64)
fn cs_meshlet_cull(@builtin(global_invocation_id) gid: vec3u) {
    let candidate_id = gid.x;
    if (candidate_id >= cfg.sizes.x || candidate_id >= arrayLength(&candidates)) {
        return;
    }
    let item = candidates[candidate_id];
    if (item.meshlet_index >= arrayLength(&meshlets) ||
        item.object_index >= arrayLength(&objects)) {
        atomicAdd(&counters[1], 1u);
        return;
    }
    let m = meshlets[item.meshlet_index];
    let obj = objects[item.object_index];
    let center = (obj.model * vec4f(m.sphere.xyz, 1.0)).xyz;
    let c0 = obj.model[0].xyz;
    let c1 = obj.model[1].xyz;
    let c2 = obj.model[2].xyz;
    // Frobenius norm is a conservative upper bound for scale even with shear.
    let radius = m.sphere.w * sqrt(dot(c0, c0) + dot(c1, c1) + dot(c2, c2));
    if (!visible_in_frustum(center, radius) ||
        safely_backfacing(m, center, radius, c0, c1, c2)) {
        return;
    }
    let slot = atomicAdd(&counters[0], 1u);
    if (slot < cfg.sizes.y && slot < arrayLength(&visible)) {
        visible[slot] = item;
    } else {
        atomicAdd(&counters[1], 1u);
    }
}
