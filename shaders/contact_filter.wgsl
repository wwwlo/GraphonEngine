// Contact visibility only; all lighting remains in its existing direct pass.
#import "common.wgsl"

@group(1) @binding(0) var resolve_depth: texture_depth_2d;
@group(1) @binding(1) var resolve_normal: texture_2d<f32>;
@group(1) @binding(2) var resolve_mask: texture_2d<u32>;
@group(1) @binding(3) var resolve_velocity: texture_2d<f32>;
@group(1) @binding(4) var raw_sun: texture_2d<u32>;
@group(1) @binding(10) var rt_visibility: texture_2d_array<u32>;
@group(1) @binding(5) var raw_local: texture_2d<u32>;
@group(1) @binding(6) var previous_sun: texture_2d<f32>;
@group(1) @binding(7) var previous_local: texture_2d<u32>;
@group(1) @binding(8) var previous_geometry: texture_2d<u32>;
// spatial, temporal, reset, nonzero frame stamp
@group(1) @binding(9) var<uniform> filter_params: vec4f;

struct ContactResolveOut {
    @location(0) sun: f32,
    @location(1) local: vec4u,
    // device depth, packed world normal, object/material mask, frame stamp
    @location(2) geometry: vec4u,
}

fn inside_contact(p: vec2i, dims: vec2i) -> bool {
    return all(p >= vec2i(0)) && all(p < dims);
}

fn packed_light(entries: vec4u, id: u32) -> u32 {
    for (var i = 0u; i < 4u; i += 1u) {
        if ((entries[i] >> 8u) == id) { return entries[i]; }
    }
    return 0u;
}

fn visibility(entry: u32) -> f32 {
    return f32(entry & 255u) / 255.0;
}

fn representative(p: vec2i, raw_dims: vec2i, full: vec2i) -> vec2i {
    return min(vec2i((vec2f(p) + 0.5) * vec2f(full) / vec2f(raw_dims)), full - vec2i(1));
}

fn contact_resolve(in: VsOut) -> ContactResolveOut {
    let full = vec2i(textureDimensions(resolve_depth));
    let p = clamp(vec2i(in.pos.xy), vec2i(0), full - vec2i(1));
    let depth = textureLoad(resolve_depth, p, 0);
    var out = ContactResolveOut(1.0, vec4u(0), vec4u(0));
    if (!(depth >= 0.0 && depth < 1.0)) { return out; }
    let normal = g1_normal_world(textureLoad(resolve_normal, p, 0));
    if (!all(abs(normal) <= vec3f(1.01))) { return out; }
    let id = textureLoad(resolve_mask, p, 0).x;
    let stamp = u32(filter_params.w);
    out.geometry = vec4u(bitcast<u32>(depth), pack2x16unorm(oct_encode(normal)), id, stamp);
    let z = linear_depth(depth);
    let raw_dims = vec2i(textureDimensions(raw_sun));
    let uv = (vec2f(p) + 0.5) / vec2f(full);
    let center = vec2i(uv * vec2f(raw_dims));

    // Bilateral reconstruction from the chosen trace resolution. Reject cross-object,
    // cross-depth and cross-normal taps before filtering or history clamp.
    var local_samples: array<vec4u, 9>;
    var weights: array<f32, 9>;
    var best = -1;
    var best_weight = 0.0;
    var sun_sum = 0.0;
    var weight_sum = 0.0;
    var sun_min = 1.0;
    var sun_max = 0.0;
    var sun_center = 1.0;
    for (var i = 0; i < 9; i += 1) {
        weights[i] = 0.0;
        local_samples[i] = vec4u(0);
        let q = center + vec2i(i % 3 - 1, i / 3 - 1);
        if (!inside_contact(q, raw_dims)) { continue; }
        let r = representative(q, raw_dims, full);
        let d = textureLoad(resolve_depth, r, 0);
        if (d >= 1.0 || textureLoad(resolve_mask, r, 0).x != id) { continue; }
        let dz = abs(linear_depth(d) - z);
        let threshold = max(0.02, z * 0.015);
        if (dz > threshold) { continue; }
        let n = g1_normal_world(textureLoad(resolve_normal, r, 0));
        let agreement = dot(n, normal);
        if (!(agreement >= 0.85)) { continue; }
        let offset = vec2f(r - p);
        let footprint = max(f32(full.x) / f32(raw_dims.x), 1.0);
        let w = exp(-dot(offset, offset) * 0.72 / (footprint * footprint) - dz / threshold * 2.0)
            * pow(max(agreement, 0.0), 8.0);
        let raw = textureLoad(raw_sun, q, 0).r;
        var sun_byte = min(raw & 65535u, 255u);
        if ((raw & 65535u) == 256u) { sun_byte = textureLoad(rt_visibility, q, 0, 0).r & 255u; }
        let sun = f32(sun_byte) / 255.0;
        weights[i] = w;
        var lights = textureLoad(raw_local, q, 0);
        for (var slot = 0u; slot < 4u; slot += 1u) {
            if ((lights[slot] & 0x8000u) != 0u) {
                let vis = textureLoad(rt_visibility, q, i32(slot + 1u), 0).r & 255u;
                lights[slot] = (lights[slot] & 0x7f00u) | vis;
            } else {
                lights[slot] &= 65535u;
            }
        }
        local_samples[i] = lights;
        sun_sum += w * sun;
        weight_sum += w;
        sun_min = min(sun_min, sun);
        sun_max = max(sun_max, sun);
        if (w > best_weight) {
            best = i;
            best_weight = w;
            sun_center = sun;
        }
    }
    // Thin geometry without a matching raw sample stays neutral; never borrow
    // a shadow from the foreground/background or a different object.
    if (best < 0 || weight_sum <= 1e-6) { return out; }
    out.sun = select(sun_center, sun_sum / weight_sum, (u32(filter_params.x) & 1u) != 0u);
    let selected = local_samples[best];
    var history_valid = false;
    var hist_sun = 1.0;
    var hist_local = vec4u(0);
    var alpha = 1.0;
    if ((u32(filter_params.x) & 2u) == 0u && filter_params.y > 0.5 && filter_params.z < 0.5) {
        let velocity = textureLoad(resolve_velocity, p, 0).xy;
        let prev_uv = uv - velocity * vec2f(0.5, -0.5);
        if (all(abs(velocity) < vec2f(4.0)) && all(prev_uv >= vec2f(0.0)) && all(prev_uv < vec2f(1.0))) {
            let prev_pixel = vec2i(prev_uv * vec2f(full));
            let g = textureLoad(previous_geometry, prev_pixel, 0);
            let prev_stamp = select(stamp - 1u, 65535u, stamp == 1u);
            // Predict depth in the previous camera. Moving Z surfaces that
            // cannot be explained by that transform are conservatively reset.
            let ndc = vec2f(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
            let world_h = frame.inv_view_proj * vec4f(ndc, depth, 1.0);
            if (abs(world_h.w) > 1e-8 && abs(world_h.w) < 1e20) {
                let clip = frame.prev_view_proj * vec4f(world_h.xyz / world_h.w, 1.0);
                if (clip.w > 1e-8 && clip.w < 1e20 && g.w == prev_stamp && g.z == id && id != 0u) {
                    let predicted = clip.z / clip.w;
                    let old_d = bitcast<f32>(g.x);
                    if (predicted >= 0.0 && predicted < 1.0 && old_d >= 0.0 && old_d < 1.0) {
                        let predicted_z = linear_depth(predicted);
                        let old_z = linear_depth(old_d);
                        let old_n = oct_decode(unpack2x16unorm(g.y));
                        if (abs(predicted_z - old_z) <= max(0.02, predicted_z * 0.015)
                            && dot(old_n, normal) >= 0.9) {
                            history_valid = true;
                            hist_sun = textureLoad(previous_sun, prev_pixel, 0).r;
                            hist_local = textureLoad(previous_local, prev_pixel, 0);
                            let speed = length(velocity * vec2f(full) * 0.5);
                            alpha = clamp(0.2 + speed * 0.08, 0.2, 1.0);
                        }
                    }
                }
            }
        }
    }
    if (history_valid) {
        out.sun = mix(clamp(hist_sun, sun_min, sun_max), out.sun, alpha);
    }

    // Match by packed light ID, not rank: neighbors and history can reorder
    // the four selected lights independently. Missing light entries never
    // contribute to the mean and never reuse another light's visibility.
    for (var i = 0u; i < 4u; i += 1u) {
        let light_id = selected[i] >> 8u;
        if (light_id == 0u) { continue; }
        var sum = 0.0;
        var count = 0.0;
        var low = 1.0;
        var high = 0.0;
        for (var j = 0; j < 9; j += 1) {
            if (weights[j] <= 0.0) { continue; }
            let entry = packed_light(local_samples[j], light_id);
            if (entry == 0u) { continue; }
            let v = visibility(entry);
            sum += v * weights[j];
            count += weights[j];
            low = min(low, v);
            high = max(high, v);
        }
        var v = visibility(selected[i]);
        if ((u32(filter_params.x) & 1u) != 0u && count > 1e-6) { v = sum / count; }
        if (history_valid) {
            let old = packed_light(hist_local, light_id);
            if (old != 0u) { v = mix(clamp(visibility(old), low, high), v, alpha); }
        }
        out.local[i] = (light_id << 8u) | u32(round(clamp(v, 0.0, 1.0) * 255.0));
    }
    return out;
}

@fragment
fn fs_contact_resolve(in: VsOut) -> ContactResolveOut {
    return contact_resolve(in);
}
struct GuidedResolveOut {
    @location(0) sun: f32,
    @location(1) local: vec4u,
}
@fragment
fn fs_contact_guided_resolve(in: VsOut) -> GuidedResolveOut {
    let result = contact_resolve(in);
    return GuidedResolveOut(result.sun, result.local);
}
