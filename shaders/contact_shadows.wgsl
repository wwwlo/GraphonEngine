// Short sun ray in camera depth; no colour/ambient darkening.
#import "common.wgsl"

struct ContactParams {
    trace: vec4f, // enabled, ray length, camera distance, thickness
    tuning: vec4f, // normal bias, strength, step budget, unused
}
@group(1) @binding(0) var contact_depth: texture_depth_2d;
@group(1) @binding(1) var contact_normal: texture_2d<f32>;
@group(1) @binding(2) var<uniform> contact_params: ContactParams;
@group(1) @binding(3) var contact_mask: texture_2d<f32>;
@group(1) @binding(4) var contact_bounds: texture_2d<f32>;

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

@fragment
fn fs_contact_trace(in: VsOut) -> @location(0) f32 {
    let params = contact_params.trace;
    let settings = contact_params.tuning;
    if (params.x < 0.5 || settings.y <= 0.0 || frame.sun_dir.w <= 0.0) {
        return 1.0;
    }
    let size = vec2i(textureDimensions(contact_depth));
    let dims = vec2f(size);
    let receiver = clamp(vec2i(in.uv * dims), vec2i(0), size - vec2i(1));
    let depth = textureLoad(contact_depth, receiver, 0);
    if (depth >= 1.0) {
        return 1.0;
    }
    let uv0 = (vec2f(receiver) + 0.5) / dims;
    let p = view_pos(uv0, depth);
    let distance = -p.z;
    if (distance >= params.z) {
        return 1.0;
    }
    let normal_world = g1_normal_world(textureLoad(contact_normal, receiver, 0));
    let normal = normalize((frame.view * vec4f(normal_world, 0.0)).xyz);
    let light = normalize((frame.view * vec4f(frame.sun_dir.xyz, 0.0)).xyz);
    if (dot(normal, light) <= 0.0) {
        return 1.0;
    }
    let start = p + normal * settings.x + light * max(settings.x * 0.5, 0.001);
    let near = frame.misc.x + 0.0001;
    let far = frame.misc.y - 0.0001;
    if (-start.z <= near || -start.z >= far) {
        return 1.0;
    }
    // Clip the world ray to the camera depth interval before projecting.
    var ray_length = params.y;
    if (light.z > 0.00001) {
        ray_length = min(ray_length, (-start.z - near) / light.z);
    } else if (light.z < -0.00001) {
        ray_length = min(ray_length, (far + start.z) / -light.z);
    }
    if (ray_length <= 0.001) {
        return 1.0;
    }
    let end = start + light * ray_length;
    let a = contact_uv(start);
    let b = contact_uv(end);
    let delta = (b - a) * dims;
    let span = max(abs(delta.x), abs(delta.y));
    let count = u32(clamp(ceil(span), 1.0, settings.z));
    let k0 = contact_inv_w(start);
    let k1 = contact_inv_w(end);
    let bias = max(settings.x * 0.25, 0.0005);
    // Expand a short depth slab modestly with distance, never into a long wall.
    let thickness = params.w * (1.0 + min(distance * 0.02, 1.0));
    if (settings.w > 0.5 && span > 2.0) {
        return contact_hiz(receiver, uv0, start, end, a * dims, delta, k0, k1, ray_length, params.y, settings.y, bias, thickness);
    }
    for (var i = 0u; i < count; i += 1u) {
        let s = (f32(i) + 0.5) / f32(count);
        let uv = mix(a, b, s);
        if (any(uv < vec2f(0.0)) || any(uv >= vec2f(1.0))) {
            break;
        }
        let pix = vec2i(uv * dims);
        if (all(pix == receiver)) {
            continue;
        }
        let scene = textureLoad(contact_depth, pix, 0);
        if (scene >= 1.0) {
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
        let ray_fade = 1.0 - smoothstep(params.y * 0.75, params.y, hit_distance);
        let distance_fade = 1.0 - smoothstep(params.z * 0.8, params.z, distance);
        let edge = min(edge_fade(uv0, 20.0), edge_fade(uv, 20.0));
        return 1.0 - settings.y * ray_fade * distance_fade * edge;
    }
    return 1.0;
}

// Traverse exact projected cell intervals. Only mip zero can report a hit.
fn contact_hiz(receiver: vec2i, uv0: vec2f, start: vec3f, end: vec3f,
               origin: vec2f, delta: vec2f, k0: f32, k1: f32,
               ray_length: f32, max_length: f32, strength: f32, bias: f32, thickness: f32) -> f32 {
    let dims = vec2f(textureDimensions(contact_depth));
    let span = max(abs(delta.x), abs(delta.y));
    let max_mip = min(textureNumLevels(contact_bounds) - 1u, 6u);
    var mip = min(max_mip, u32(max(0.0, floor(log2(max(span, 1.0))) - 1.0)));
    var s = 0.0;
    let eps = min(0.0001, 0.001 / max(span, 1.0));
    let budget = u32(contact_params.tuning.z) + 2u * (max_mip + 1u);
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
        if (overlaps && any(cell != receiver)) {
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
            return 1.0 - strength * ray_fade * distance_fade * min(edge_fade(uv0, 20.0), edge_fade(hit_uv, 20.0));
        }
        s = exit_s;
        mip = min(mip + 1u, max_mip);
    }
    return 1.0;
}

@fragment
fn fs_contact_combine(in: VsOut) -> @location(0) f32 {
    let size = vec2i(textureDimensions(contact_mask));
    let pix = clamp(vec2i(in.uv * vec2f(size)), vec2i(0), size - vec2i(1));
    return textureLoad(contact_mask, pix, 0).r;
}
