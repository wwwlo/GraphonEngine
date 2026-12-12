// GraphonEngine foliage camera culling. Four strictly ordered GPU passes:
// Region -> Parent -> Leaf -> Instance. Conservative spheres are in world
// coordinates. Only the main camera's params5.x marker is modified; shadow,
// RT, probe and reflection geometry retain their own visibility.

struct Object {
    model: mat4x4f,
    normal_mat: mat4x4f,
    prev_model: mat4x4f,
    albedo: vec4f,
    params: vec4f,
    params2: vec4f,
    bounds: vec4f,
    info: vec4f,
    params3: vec4f,
    params4: vec4f,
    params5: vec4f,
    params6: vec4f,
};

struct Cluster {
    sphere: vec4f,
    aabb_min: vec4f,
    aabb_max: vec4f,
    cell_page: vec4i,
    owner_layer: vec4u,
    children: vec4u,
};

struct FoliageInstance {
    object_slot: u32,
    species: u32,
    stable_id: vec2u,
};

struct Params {
    view_proj: mat4x4f,
    counts: vec4u,     // regions, parents, leaves, foliage instances
    offsets: vec4u,    // parent statuses=0, leaf=parents, instance=parents+leaves
};

@group(0) @binding(0) var<storage, read_write> objects: array<Object>;
@group(0) @binding(1) var<storage, read> regions: array<Cluster>;
@group(0) @binding(2) var<storage, read> parents: array<Cluster>;
@group(0) @binding(3) var<storage, read> leaves: array<Cluster>;
@group(0) @binding(4) var<storage, read> foliage: array<FoliageInstance>;
@group(0) @binding(5) var<storage, read_write> statuses: array<u32>;
@group(0) @binding(6) var<storage, read> restore: array<u32>;
@group(0) @binding(7) var<uniform> params: Params;

// 0=outside, 1=intersecting or unknown, 2=fully inside.
// This matches Frustum::classify_sphere (DirectX clip z [0,1]).
fn classify_sphere(sphere: vec4f, inherited: u32) -> u32 {
    if (inherited != 1u) { return inherited; }
    let center = sphere.xyz;
    let radius = sphere.w;
    // Unbounded/NaN/deformed geometry must never be rejected.
    if (!(radius >= 0.0 && radius < 3.402823e38) ||
        any(!(abs(center) < vec3f(3.0e37)))) {
        return 1u;
    }
    let vp = params.view_proj;
    let r0 = vec4f(vp[0].x, vp[1].x, vp[2].x, vp[3].x);
    let r1 = vec4f(vp[0].y, vp[1].y, vp[2].y, vp[3].y);
    let r2 = vec4f(vp[0].z, vp[1].z, vp[2].z, vp[3].z);
    let r3 = vec4f(vp[0].w, vp[1].w, vp[2].w, vp[3].w);
    let planes = array<vec4f, 6>(r3 + r0, r3 - r0, r3 + r1, r3 - r1, r2, r3 - r2);
    var inside = true;
    for (var p = 0u; p < 6u; p = p + 1u) {
        let plane = planes[p];
        let normal_length = length(plane.xyz);
        if (!(normal_length > 0.0)) { return 1u; }
        let d = dot(plane.xyz, center) + plane.w;
        let r = radius * normal_length;
        if (!(d == d) || !(r == r)) { return 1u; }
        if (d < -r) { return 0u; }
        if (!(d >= r)) { inside = false; }
    }
    return select(1u, 2u, inside);
}

@compute @workgroup_size(64)
fn cull_regions(@builtin(global_invocation_id) gid: vec3u) {
    let i = gid.x;
    if (i >= params.counts.x) { return; }
    let c = regions[i];
    let state = classify_sphere(c.sphere, 1u);
    let end = c.children.x + c.children.y;
    for (var j = c.children.x; j < end; j++) {
        statuses[params.offsets.x + j] = state;
    }
}

@compute @workgroup_size(64)
fn cull_parents(@builtin(global_invocation_id) gid: vec3u) {
    let i = gid.x;
    if (i >= params.counts.y) { return; }
    let c = parents[i];
    let state = classify_sphere(c.sphere, statuses[params.offsets.x + i]);
    let end = c.children.x + c.children.y;
    for (var j = c.children.x; j < end; j++) {
        statuses[params.offsets.y + j] = state;
    }
}

@compute @workgroup_size(64)
fn cull_leaves(@builtin(global_invocation_id) gid: vec3u) {
    let i = gid.x;
    if (i >= params.counts.z) { return; }
    let c = leaves[i];
    let state = classify_sphere(c.sphere, statuses[params.offsets.y + i]);
    let end = c.children.x + c.children.y;
    for (var j = c.children.x; j < end; j++) {
        statuses[params.offsets.z + j] = state;
    }
}

@compute @workgroup_size(64)
fn cull_instances(@builtin(global_invocation_id) gid: vec3u) {
    let i = gid.x;
    if (i >= params.counts.w) { return; }
    let slot = foliage[i].object_slot;
    if (slot >= arrayLength(&objects) || 2u * slot + 1u >= arrayLength(&restore)) {
        return;
    }
    let source = bitcast<f32>(restore[2u * slot + 1u]);
    var value = source;
    if (restore[2u * slot] != 0u) {
        let state = classify_sphere(objects[slot].bounds, statuses[params.offsets.z + i]);
        if (state == 0u) { value = -1.0; }
    }
    // Always restore original movement flag, including after camera moves
    // and when a material becomes dynamically deformed/ineligible.
    objects[slot].params5.x = value;
}