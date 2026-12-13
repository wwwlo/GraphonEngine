// GPU-driven multi-volume foliage shadow classification.
//
// Region, parent and leaf bounds are classified against the same normalized
// planes used by the regular CSM/point-shadow culler. The fast path fuses
// leaf classification and parallel canonical-slot mask scattering into one
// workgroup per leaf; the legacy four-dispatch path stays available. The result
// is a 40-volume pair of outside/inside bitmasks per canonical Object slot.
// Deformed/nonstatic objects are never given a hierarchy mask. The regular
// shadow shader remains authoritative for intersecting leaves and every
// other caster. No CPU visible-shadow list or GPU readback is involved.

struct Cluster {
    sphere: vec4f,
    aabb_min: vec4f,
    aabb_max: vec4f,
    cell_page: vec4i,
    owner_layer: vec4u,
    children: vec4u, // start, count, parent index, unused
}
struct FoliageInstance {
    object_slot: u32,
    species: u32,
    stable_id: vec2u,
}
struct Params {
    counts: vec4u, // region, parent, leaf, foliage instances
    settings: vec4u,   // volume count, canonical Object count, unused
}
@group(0) @binding(0) var<storage, read> regions: array<Cluster>;
@group(0) @binding(1) var<storage, read> parents: array<Cluster>;
@group(0) @binding(2) var<storage, read> leaves: array<Cluster>;
@group(0) @binding(3) var<storage, read> foliage: array<FoliageInstance>;
@group(0) @binding(4) var<storage, read_write> states: array<vec4u>;
@group(0) @binding(5) var<storage, read_write> masks: array<vec4u>;
@group(0) @binding(6) var<storage, read> safe: array<u32>;
@group(0) @binding(7) var<uniform> planes: array<vec4f, 240u>;
@group(0) @binding(8) var<uniform> params: Params;

const OUTSIDE: u32 = 0u;
const INTERSECT: u32 = 1u;
const INSIDE: u32 = 2u;

fn classify(center_radius: vec4f, volume: u32) -> u32 {
    let center = center_radius.xyz;
    let radius = center_radius.w;
    // Unreliable bounds must fail open: never drop potentially visible
    // shadow casters based on NaN, infinity, or degenerate spheres.
    if (!(radius > 0.0 && radius < 3.0e37) ||
        any(!(abs(center) < vec3f(3.0e37)))) {
        return INTERSECT;
    }
    var fully_inside = true;
    for (var p = 0u; p < 6u; p++) {
        let plane = planes[volume * 6u + p];
        let distance = dot(plane.xyz, center) + plane.w;
        if (!(abs(distance) < 3.0e37)) {
            return INTERSECT;
        }
        if (distance < -radius) {
            return OUTSIDE;
        }
        if (distance < radius) {
            fully_inside = false;
        }
    }
    if (fully_inside) { return INSIDE; }
    return INTERSECT;
}

// x/y encode OUTSIDE for volumes 0..31 / 32..39; z/w encode INSIDE.
// Thus any all-inside ancestor can bypass all six per-instance plane tests.
fn has(mask: vec4u, volume: u32, outside: bool) -> bool {
    let bit = 1u << (volume & 31u);
    if (volume < 32u) {
        if (outside) { return (mask.x & bit) != 0u; }
        return (mask.z & bit) != 0u;
    }
    if (outside) { return (mask.y & bit) != 0u; }
    return (mask.w & bit) != 0u;
}

fn record(mask: vec4u, volume: u32, outside: bool) -> vec4u {
    var result = mask;
    let bit = 1u << (volume & 31u);
    if (volume < 32u) {
        if (outside) { result.x = result.x | bit; }
        else { result.z = result.z | bit; }
    } else {
        if (outside) { result.y = result.y | bit; }
        else { result.w = result.w | bit; }
    }
    return result;
}

fn classify_inherited(ancestor: vec4u, sphere: vec4f) -> vec4u {
    var result = ancestor;
    for (var v = 0u; v < params.settings.x; v++) {
        if (has(ancestor, v, true) || has(ancestor, v, false)) {
            continue;
        }
        let state = classify(sphere, v);
        if (state == OUTSIDE) { result = record(result, v, true); }
        if (state == INSIDE) { result = record(result, v, false); }
    }
    return result;
}

@compute @workgroup_size(64)
fn shadow_regions(@builtin(global_invocation_id) gid: vec3u) {
    let i = gid.x;
    if (i >= params.counts.x) { return; }
    states[i] = classify_inherited(vec4u(0u), regions[i].sphere);
}

@compute @workgroup_size(64)
fn shadow_parents(@builtin(global_invocation_id) gid: vec3u) {
    let i = gid.x;
    if (i >= params.counts.y) { return; }
    let c = parents[i];
    let region = c.children.z;
    if (region >= params.counts.x) { states[params.counts.x + i] = vec4u(0u); return; }
    let inherited = states[region];
    states[params.counts.x + i] = classify_inherited(inherited, c.sphere);
}

@compute @workgroup_size(64)
fn shadow_leaves(@builtin(global_invocation_id) gid: vec3u) {
    let i = gid.x;
    if (i >= params.counts.z) { return; }
    let c = leaves[i];
    let parent = c.children.z;
    if (parent >= params.counts.y) { states[params.counts.x + params.counts.y + i] = vec4u(0u); return; }
    let inherited = states[params.counts.x + parent];
    states[params.counts.x + params.counts.y + i] =
        classify_inherited(inherited, c.sphere);
}

// Leaf rows have <= 256 members. One thread per leaf owns its complete,
// disjoint Object slot range; no atomics, no prefix/scan, no CPU mapping.
// Ineligible/deforming instances are left with zero masks and use the
// existing per-instance six-plane classification.
@compute @workgroup_size(64)
fn shadow_scatter(@builtin(global_invocation_id) gid: vec3u) {
    let i = gid.x;
    if (i >= params.counts.z) { return; }
    let c = leaves[i];
    let inherited = states[params.counts.x + params.counts.y + i];
    let end = min(c.children.x + c.children.y, params.counts.w);
    for (var j = c.children.x; j < end; j++) {
        let slot = foliage[j].object_slot;
        if (slot < params.settings.y && slot < arrayLength(&masks) &&
            slot < arrayLength(&safe) && safe[slot] != 0u) {
            masks[slot] = inherited;
        }
    }
}

// Three-dispatch path. Lane 0 computes the leaf mask once and
// broadcasts through workgroup memory; 64 lanes scatter distinct slots.
// Each workgroup owns exactly one leaf and needs no atomics.
var<workgroup> shared_leaf_mask: vec4u;

@compute @workgroup_size(64)
fn shadow_leaves_scatter(
    @builtin(workgroup_id) wg: vec3u,
    @builtin(local_invocation_index) lane: u32,
) {
    let i = wg.x;
    if (i >= params.counts.z) { return; }
    let c = leaves[i];
    if (lane == 0u) {
        var mask = vec4u(0u);
        let parent = c.children.z;
        if (parent < params.counts.y) {
            let ancestor = states[params.counts.x + parent];
            mask = classify_inherited(ancestor, c.sphere);
        }
        // Keep the hierarchy state buffer valid for debug/parity paths.
        states[params.counts.x + params.counts.y + i] = mask;
        shared_leaf_mask = mask;
    }
    workgroupBarrier();

    // Each invocation covers leaf members lane, lane+64, lane+128, ...
    // Use the four-pass fallback above the GPU workgroup-count limit.
    let end = min(c.children.x + c.children.y, params.counts.w);
    for (var j = c.children.x + lane; j < end; j += 64u) {
        let slot = foliage[j].object_slot;
        if (slot < params.settings.y && slot < arrayLength(&masks) &&
            slot < arrayLength(&safe) && safe[slot] != 0u) {
            masks[slot] = shared_leaf_mask;
        }
    }
}
