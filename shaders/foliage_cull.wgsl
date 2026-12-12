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
    offsets: vec4u,    // parent=0, leaf=parents, instance=parents+leaves, density=...+instances
    density: vec4f,    // viewport height, start radius in px, minimum density, max change per frame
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

// The leaf's mean-instance radius is stored in aabb_min.w by the extractor.
// Use projected geometry size, not the leaf's 4m spatial cell extent;
// otherwise a distant patch would stay at full density indefinitely.
fn projected_radius_pixels(sphere: vec4f) -> f32 {
    let radius = sphere.w;
    if (!(radius > 0.0 && radius < 3.0e37) ||
        any(!(abs(sphere.xyz) < vec3f(3.0e37)))) {
        return 1.0e20; // Fail open for invalid bounds.
    }
    let clip = params.view_proj * vec4f(sphere.xyz, 1.0);
    let vp = params.view_proj;
    let r1 = vec3f(vp[0].y, vp[1].y, vp[2].y);
    let r3 = vec3f(vp[0].w, vp[1].w, vp[2].w);
    if (!(clip.w > radius * length(r3) + 1e-4)) {
        return 1.0e20; // Crosses near plane or camera: retain geometry.
    }
    let projected = radius * length(r1) / clip.w * (params.density.x * 0.5);
    if (!(projected >= 0.0 && projected < 3.0e37)) {
        return 1.0e20;
    }
    return projected;
}

fn desired_leaf_density(c: Cluster) -> f32 {
    let min_density = params.density.z;
    if (min_density >= 0.999) { return 1.0; }
    let mean_radius = c.aabb_min.w;
    if (!(mean_radius > 0.0 && mean_radius < 3.0e37)) {
        return 1.0;
    }
    let pixel_radius = projected_radius_pixels(vec4f(c.sphere.xyz, mean_radius));
    let full_px = max(params.density.y, 0.5);
    let t = clamp((pixel_radius / full_px - 0.25) / 0.75, 0.0, 1.0);
    let curve = t * t * (3.0 - 2.0 * t);
    return min_density + (1.0 - min_density) * curve;
}

// Fixed hash of the stable 64-bit object identity, independent of order,
// world-cell page or frame number. Nested selection is stable under density
// changes, with no camera-induced reshuffling of the accepted subset.
fn stable_random(id: vec2u) -> f32 {
    var x = id.x ^ (id.y * 0x9e3779b9u);
    x = (x ^ (x >> 16u)) * 0x7feb352du;
    x = (x ^ (x >> 15u)) * 0x846ca68bu;
    x = x ^ (x >> 16u);
    return f32(x & 0x00ffffffu) * (1.0 / 16777216.0);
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
    let wanted = desired_leaf_density(c);
    // Persist quantized density per leaf in a trailing status table.
    // 0 is an initialization sentinel after topology changes. A small
    // dead zone prevents oscillation at a static-camera threshold;
    // bounded transitions spread detail changes over several frames.
    let old = statuses[params.offsets.w + i];
    var density = wanted;
    if (old != 0u) {
        let previous = f32(old) * (1.0 / 65535.0);
        if (abs(wanted - previous) < (1.0 / 256.0)) {
            density = previous;
        } else {
            density = previous + clamp(wanted - previous,
                -params.density.w, params.density.w);
        }
    }
    let encoded = max(1u, u32(round(clamp(density, 0.0, 1.0) * 65535.0)));
    statuses[params.offsets.w + i] = encoded;
    let inherited_and_density = state | (encoded << 2u);
    let end = c.children.x + c.children.y;
    for (var j = c.children.x; j < end; j++) {
        statuses[params.offsets.z + j] = inherited_and_density;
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
        let inherited_and_density = statuses[params.offsets.z + i];
        let state = classify_sphere(objects[slot].bounds, inherited_and_density & 3u);
        if (state == 0u) {
            value = -1.0;
        } else if (params.density.z < 0.999) {
            let leaf_density = f32(inherited_and_density >> 2u) * (1.0 / 65535.0);
            let individual_px = projected_radius_pixels(objects[slot].bounds);
            let full_px = max(params.density.y, 0.5);
            // Preserve any member with readable on-screen geometry even
            // if most of its leaf consists of tiny distant vegetation.
            // Fully preserve large geometry, but do not bypass the leaf's
            // temporal slew for tiny members close to the density threshold.
            let large_t = clamp((individual_px / full_px - 0.75) * 4.0, 0.0, 1.0);
            let detail_preserve = large_t * large_t * (3.0 - 2.0 * large_t);
            let retain = max(leaf_density, detail_preserve);
            if (stable_random(foliage[i].stable_id) >= retain) {
                value = -1.0;
            }
        }
    }
    // Always restore original movement flag, including after camera moves
    // and when a material becomes dynamically deformed/ineligible.
    objects[slot].params5.x = value;
}