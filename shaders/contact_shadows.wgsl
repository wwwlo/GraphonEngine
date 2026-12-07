// Short sun ray in camera depth; no colour/ambient darkening.
#import "common.wgsl"
#import "contact_sampling.wgsl"

struct ContactParams {
    trace: vec4f, // enabled, ray length, camera distance, thickness
    tuning: vec4f, // normal bias, strength, step budget, local count + Hi-Z bit 3
    source: vec4f, // local emitter radius (m), VGSF enabled, reserved
}
@group(1) @binding(0) var contact_depth: texture_depth_2d;
@group(1) @binding(1) var contact_normal: texture_2d<f32>;
@group(1) @binding(2) var<uniform> contact_params: ContactParams;
@group(1) @binding(3) var contact_mask: texture_2d<f32>;
@group(1) @binding(4) var contact_bounds: texture_2d<f32>;
@group(1) @binding(5) var csm_resolved: texture_2d<f32>;
@group(1) @binding(6) var contact_blue_noise: texture_2d<f32>;
@group(1) @binding(7) var caster_mask: texture_2d<u32>;
@group(1) @binding(8) var<storage, read> excluded_casters: array<u32>;
@group(1) @binding(10) var<storage, read> contact_tiles: array<vec2u>;
@group(1) @binding(11) var previous_tile_budget: texture_2d_array<u32>;

@vertex
fn vs_contact_tile(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> VsOut {
    let corners = array<vec2u, 6>(vec2u(0, 0), vec2u(1, 0), vec2u(0, 1),
        vec2u(0, 1), vec2u(1, 0), vec2u(1, 1));
    let extent = contact_tiles[0];
    let pixel = min(contact_tiles[ii + 1u] * 8u + corners[vi] * 8u, extent);
    let uv = vec2f(pixel) / vec2f(extent);
    return VsOut(vec4f(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0), uv);
}

// Matches MAX_POINT_LIGHTS, CLUSTER_TILES/SLICES and CLUSTER_LIST_CAP on CPU.
const CONTACT_LIGHT_CAP: u32 = 32u;
const CONTACT_CLUSTER_TILES: u32 = 16u;
const CONTACT_CLUSTER_SLICES: u32 = 16u;
const CONTACT_CLUSTER_LIST_CAP: u32 = 16u;
const CONTACT_CLUSTER_STRIDE: u32 = 1u + CONTACT_CLUSTER_LIST_CAP;
@group(0) @binding(1) var<uniform> contact_lights: array<PointLight, CONTACT_LIGHT_CAP>;
@group(0) @binding(2) var<storage, read> contact_clusters: array<u32>;

fn contact_uv(p: vec3f) -> vec2f {
    if (frame.gi_accum.w > 0.5) {
        return vec2f(0.5 + p.x / (2.0 * frame.fog.z * frame.misc.z),
                     0.5 - p.y / (2.0 * frame.fog.z));
    }
    return project_to_uv(p);
}

fn contact_inv_w(p: vec3f) -> f32 {
    return select(1.0 / max(-p.z, 1e-5), 1.0, frame.gi_accum.w > 0.5);
}

// Perspective-correct interpolant at an evenly spaced screen-space parameter.
fn contact_world_fraction(s: f32, k0: f32, k1: f32) -> f32 {
    return s * k1 / mix(k0, k1, s);
}

// Count + sorted 24-bit G-buffer object hashes. Mip zero only: the
// conservative hierarchy can retain excluded depth, but cannot report it.
fn can_cast_contact(pixel: vec2i) -> bool {
    let count = min(excluded_casters[0], arrayLength(&excluded_casters) - 1u);
    if (count == 0u) { return true; }
    let id = (textureLoad(caster_mask, pixel, 0).x >> 1u) & 0x00ffffffu;
    var lo = 0u;
    var hi = count;
    while (lo < hi) {
        let middle = lo + (hi - lo) / 2u;
        let candidate = excluded_casters[middle + 1u];
        if (candidate == id) { return false; }
        if (candidate < id) { lo = middle + 1u; }
        else { hi = middle; }
    }
    return true;
}

// Low 16 bits: visibility or hybrid miss sentinel. High 16 bits: FP16
// receiver-to-hit distance in metres, zero means unavailable.
// Prior budget can only increase the ray count; never skip a current sample.
// Rank swaps are conservative: use the maximum of the local rank budgets.
fn extra_rays(pixel: vec2i, sun: bool, angle: f32) -> u32 {
    if contact_params.source.z < 3.0 || angle <= 0.0 || (u32(contact_params.tuning.w) & 64u) == 0u { return 0u; }
    let tile = pixel / 8;
    if any(tile >= vec2i(textureDimensions(previous_tile_budget))) { return 0u; }
    var budget = 0u;
    if sun {
        budget = textureLoad(previous_tile_budget, tile, 0, 0).r;
    } else {
        for (var k = 1u; k < textureNumLayers(previous_tile_budget); k++) {
            budget = max(budget, textureLoad(previous_tile_budget, tile, i32(k), 0).r);
        }
    }
    return select(0u, 0x80000000u, budget >= 3u);
}

fn contact_trace(receiver: vec2i, p: vec3f, normal: vec3f, light: vec3f, max_length: f32, strength: f32, extra: u32) -> u32 {
    if (contact_params.trace.x < 0.5 || strength <= 0.0 || -p.z >= contact_params.trace.z
        || dot(normal, light) <= 0.0 || max_length <= 0.001) { return 255u; }
    let screen = contact_screen_trace(receiver, p, normal, light, max_length, strength);
    if (screen.x < 1.0) {
        let packed = contact_pack_sample(screen.x, select(0.0, screen.y, contact_params.source.y > 0.5));
        // Quantized 255 is a screen hit too: the extra request must retain
        // the primary sample rather than reinterpret it as a screen miss.
        return packed | extra;
    }
    let bias = max(contact_params.tuning.x, 0.001);
    if ((u32(contact_params.tuning.w) & 64u) != 0u && max_length - max(bias * 0.5, 0.001) > 0.0001) {
        return 256u | extra;
    }
    return 255u;
}

fn contact_screen_trace(receiver: vec2i, p: vec3f, normal: vec3f, light: vec3f, max_length: f32, strength: f32) -> vec2f {
    let params = contact_params.trace;
    let settings = contact_params.tuning;
    let size = vec2i(textureDimensions(contact_depth));
    let dims = vec2f(size);
    let uv0 = (vec2f(receiver) + 0.5) / dims;
    let distance = -p.z;
    if (params.x < 0.5 || strength <= 0.0 || distance >= params.z || dot(normal, light) <= 0.0) {
        return vec2f(1.0, 0.0);
    }
    let start = p + normal * settings.x + light * max(settings.x * 0.5, 0.001);
    let near = frame.misc.x + 0.0001;
    let far = frame.misc.y - 0.0001;
    if (-start.z <= near || -start.z >= far) {
        return vec2f(1.0, 0.0);
    }
    // Clip the world ray to the camera depth interval before projecting.
    var ray_length = max_length;
    if (light.z > 0.00001) {
        ray_length = min(ray_length, (-start.z - near) / light.z);
    } else if (light.z < -0.00001) {
        ray_length = min(ray_length, (far + start.z) / -light.z);
    }
    if (ray_length <= 0.001) {
        return vec2f(1.0, 0.0);
    }
    let end = start + light * ray_length;
    let a = contact_uv(start);
    let b = contact_uv(end);
    let delta = (b - a) * dims;
    let span = max(abs(delta.x), abs(delta.y));
    let count = u32(clamp(ceil(span), 1.0, contact_step_budget(span, distance)));
    let k0 = contact_inv_w(start);
    let k1 = contact_inv_w(end);
    let bias = max(settings.x * 0.25, 0.0005);
    // Expand a short depth slab modestly with distance, never into a long wall.
    let thickness = max(params.w * (1.0 + min(distance * 0.02, 1.0)), bias + 0.0005);
    if ((u32(settings.w) & 8u) != 0u && span > 2.0) {
        return contact_hiz(receiver, uv0, start, end, a * dims, delta, k0, k1, ray_length, max_length, strength, bias, thickness);
    }
    // DDA sub-step jitter only: the exact Hi-Z cell traversal stays conservative.
    var phase = 0.5;
    if ((u32(settings.w) & 16u) != 0u) {
        let noise_size = vec2i(textureDimensions(contact_blue_noise));
        let noise = textureLoad(contact_blue_noise, receiver % noise_size, 0).r;
        phase = mix(0.25, 0.75, fract(noise + frame.shadows.y * 0.61803398875));
    }
    for (var i = 0u; i < count; i += 1u) {
        let s = (f32(i) + phase) / f32(count);
        let uv = mix(a, b, s);
        if (any(uv < vec2f(0.0)) || any(uv >= vec2f(1.0))) {
            break;
        }
        let pix = vec2i(uv * dims);
        if (all(pix == receiver)) {
            continue;
        }
        let scene = textureLoad(contact_depth, pix, 0);
        if (scene >= 1.0 || !can_cast_contact(pix)) {
            continue;
        }
        let surface = linear_depth(scene);
        let t0 = contact_world_fraction(f32(i) / f32(count), k0, k1);
        let t1 = contact_world_fraction(f32(i + 1u) / f32(count), k0, k1);
        let z0 = -mix(start.z, end.z, t0);
        let z1 = -mix(start.z, end.z, t1);
        let low = min(z0, z1);
        let high = max(z0, z1);
        // Interval/slab intersection, not an unrestricted behind-depth test.
        if (high < surface + bias || low > surface + thickness) {
            continue;
        }
        // Refine the first slab entry along this projected segment analytically.
        var hit = t0;
        if (abs(z1 - z0) > 0.00001) {
            let boundary = select(surface + thickness, surface + bias, z1 > z0);
            hit = mix(t0, t1, clamp((boundary - z0) / (z1 - z0), 0.0, 1.0));
        }
        let hit_distance = hit * ray_length;
        let ray_fade = 1.0 - smoothstep(max_length * 0.75, max_length, hit_distance);
        let distance_fade = 1.0 - smoothstep(params.z * 0.8, params.z, distance);
        let edge = min(edge_fade(uv0, 20.0), edge_fade(uv, 20.0));
        return vec2f(1.0 - strength * ray_fade * distance_fade * edge, hit_distance);
    }
    return vec2f(1.0, 0.0);
}

fn contact_step_budget(span: f32, distance: f32) -> f32 {
    let cap = contact_params.tuning.z;
    if ((u32(contact_params.tuning.w) & 32u) == 0u) { return cap; }
    let fade = smoothstep(contact_params.trace.z * 0.5, contact_params.trace.z, distance);
    let projected = max(4.0, ceil(span * mix(1.0, 0.5, fade)));
    return min(cap, projected);
}

// Traverse exact projected cell intervals. Only mip zero can report a hit.
fn contact_hiz(receiver: vec2i, uv0: vec2f, start: vec3f, end: vec3f,
               origin: vec2f, delta: vec2f, k0: f32, k1: f32,
               ray_length: f32, max_length: f32, strength: f32, bias: f32, thickness: f32) -> vec2f {
    let dims = vec2f(textureDimensions(contact_depth));
    let span = max(abs(delta.x), abs(delta.y));
    let max_mip = min(textureNumLevels(contact_bounds) - 1u, 6u);
    var mip = min(max_mip, u32(max(0.0, floor(log2(max(span, 1.0))) - 1.0)));
    var s = 0.0;
    let eps = min(0.0001, 0.001 / max(span, 1.0));
    let budget = u32(contact_step_budget(span, -start.z)) + 2u * (max_mip + 1u);
    for (var iter = 0u; iter < budget && s < 1.0; iter += 1u) {
        let q = origin + delta * min(s + eps, 1.0);
        if (any(q < vec2f(0.0)) || any(q >= dims)) { break; }
        let cell_size = f32(1u << mip);
        let cell = vec2i(floor(q / cell_size));
        let boundary = (vec2f(cell) + select(vec2f(0.0), vec2f(1.0), delta > vec2f(0.0))) * cell_size;
        var exit_s = 1.0;
        if (abs(delta.x) > 1e-6) { exit_s = min(exit_s, (boundary.x - origin.x) / delta.x); }
        if (abs(delta.y) > 1e-6) { exit_s = min(exit_s, (boundary.y - origin.y) / delta.y); }
        exit_s = clamp(exit_s, min(s + eps, 1.0), 1.0);
        let t0 = contact_world_fraction(s, k0, k1);
        let t1 = contact_world_fraction(exit_s, k0, k1);
        let z0 = -mix(start.z, end.z, t0);
        let z1 = -mix(start.z, end.z, t1);
        let bounds = textureLoad(contact_bounds, cell, i32(mip)).rg;
        var overlaps = false;
        if (bounds.x <= bounds.y) {
            overlaps = max(z0, z1) >= linear_depth(bounds.x) + bias
                && min(z0, z1) <= linear_depth(bounds.y) + thickness;
        }
        if (overlaps && mip > 0u) {
            mip -= 1u;
            continue;
        }
        if (overlaps && any(cell != receiver) && can_cast_contact(cell)) {
            let surface = linear_depth(bounds.x);
            var hit = t0;
            if (abs(z1 - z0) > 1e-5) {
                let slab = select(surface + thickness, surface + bias, z1 > z0);
                hit = mix(t0, t1, clamp((slab - z0) / (z1 - z0), 0.0, 1.0));
            }
            let hit_uv = (origin + delta * s) / dims;
            let ray_fade = 1.0 - smoothstep(max_length * 0.75, max_length, hit * ray_length);
            let max_distance = contact_params.trace.z;
            let distance_fade = 1.0 - smoothstep(max_distance * 0.8, max_distance, -start.z);
            return vec2f(1.0 - strength * ray_fade * distance_fade * min(edge_fade(uv0, 20.0), edge_fade(hit_uv, 20.0)), hit * ray_length);
        }
        s = exit_s;
        mip = min(mip + 1u, max_mip);
    }
    return vec2f(1.0, 0.0);
}

@fragment
fn fs_contact_trace(in: VsOut) -> @location(0) u32 {
    let size = vec2i(textureDimensions(contact_depth));
    let pix = clamp(vec2i(in.uv * vec2f(size)), vec2i(0), size - vec2i(1));
    let depth = textureLoad(contact_depth, pix, 0);
    if (depth >= 1.0 || frame.sun_dir.w <= 0.0) { return 255u; }
    let uv = (vec2f(pix) + 0.5) / vec2f(size);
    let p = view_pos(uv, depth);
    let n = g1_normal_world(textureLoad(contact_normal, pix, 0));
    let normal = normalize((frame.view * vec4f(n, 0.0)).xyz);
    var light = normalize((frame.view * vec4f(frame.sun_dir.xyz, 0.0)).xyz);
    if contact_params.source.y > 0.5 {
        light = contact_sample_direction(light, pix, 0u, contact_sun_angle());
    }
    let extra = extra_rays(vec2i(in.pos.xy), true, contact_sun_angle());
    return contact_trace(pix, p, normal, light, contact_params.trace.y, contact_params.tuning.y, extra);
}

// Four ranked local lights per pixel. Each 16-bit channel stores a one-based
// current-frame light index in the high byte and UNORM8 visibility below.
@fragment
fn fs_contact_local(in: VsOut) -> @location(0) vec4u {
    let size = vec2i(textureDimensions(contact_depth));
    let pix = clamp(vec2i(in.uv * vec2f(size)), vec2i(0), size - vec2i(1));
    let depth = textureLoad(contact_depth, pix, 0);
    let limit = min(u32(contact_params.tuning.w) % 8u, 4u);
    if (depth >= 1.0 || limit == 0u || contact_params.trace.x < 0.5) { return vec4u(0); }
    let uv = (vec2f(pix) + 0.5) / vec2f(size);
    let p = view_pos(uv, depth);
    if (-p.z >= contact_params.trace.z) { return vec4u(0); }
    let n = g1_normal_world(textureLoad(contact_normal, pix, 0));
    let normal = normalize((frame.view * vec4f(n, 0.0)).xyz);
    let world = world_pos(uv, depth);
    let nd = clamp((-p.z - frame.misc.x) / (frame.misc.y - frame.misc.x), 0.0, 0.9999);
    let xy = min(vec2u(uv * f32(CONTACT_CLUSTER_TILES)), vec2u(CONTACT_CLUSTER_TILES - 1u));
    let cluster = ((u32(nd * f32(CONTACT_CLUSTER_SLICES)) * CONTACT_CLUSTER_TILES + xy.y)
        * CONTACT_CLUSTER_TILES + xy.x) * CONTACT_CLUSTER_STRIDE;
    var ids = vec4u(0);
    var scores = vec4f(0.0);
    for (var j = 0u; j < min(contact_clusters[cluster], CONTACT_CLUSTER_LIST_CAP); j += 1u) {
        let id = contact_clusters[cluster + 1u + j];
        if (id >= CONTACT_LIGHT_CAP) { continue; }
        let pl = contact_lights[id];
        let to_light = pl.pos_radius.xyz - world;
        let dist = length(to_light);
        if (dist <= 1e-5 || dist >= pl.pos_radius.w || pl.color.w <= 0.0) { continue; }
        let l = to_light / dist;
        let score = max(dot(n, l), 0.0) * spot_factor(pl, l)
            * point_light_falloff(dist, pl.pos_radius.w) * max(max(pl.color.r, pl.color.g), pl.color.b) * pl.color.w;
        if (score <= 0.0) { continue; }
        var rank = 0u;
        while (rank < limit && (scores[rank] > score || (scores[rank] == score && ids[rank] < id + 1u))) { rank += 1u; }
        if (rank == limit) { continue; }
        var k = limit - 1u;
        while (k > rank) {
            scores[k] = scores[k - 1u];
            ids[k] = ids[k - 1u];
            k -= 1u;
        }
        scores[rank] = score;
        ids[rank] = id + 1u;
    }
    var result = vec4u(0);
    for (var i = 0u; i < limit; i += 1u) {
        if (ids[i] == 0u) { continue; }
        let pl = contact_lights[ids[i] - 1u];
        let to_light = pl.pos_radius.xyz - world;
        let dist = length(to_light);
        var light = normalize((frame.view * vec4f(to_light / dist, 0.0)).xyz);
        if contact_params.source.y > 0.5 {
            light = contact_sample_direction(light, pix, ids[i], contact_local_angle(contact_params.source.x, dist));
        }
        let length_limit = min(contact_params.trace.y * pl.cone.w, max(dist - contact_params.tuning.x, 0.0));
        let extra = extra_rays(vec2i(in.pos.xy), false, contact_local_angle(contact_params.source.x, dist));
        let vis = contact_trace(pix, p, normal, light, length_limit, contact_params.tuning.y * pl.color.w, extra);
        // Bit 15 marks a screen miss; bit 31 requests extra rays even on hits.
        result[i] = (ids[i] << 8u) | select(vis, (vis & 0xffff0000u) | 0x80ffu, (vis & 65535u) == 256u);
    }
    return result;
}

@fragment
fn fs_contact_combine(in: VsOut) -> @location(0) f32 {
    let size = vec2i(textureDimensions(contact_mask));
    let pix = clamp(vec2i(in.uv * vec2f(size)), vec2i(0), size - vec2i(1));
    if (frame.sun_dir.w <= 0.0) { return 1.0; }
    return min(textureLoad(contact_mask, pix, 0).r, textureLoad(csm_resolved, pix, 0).r);
}
