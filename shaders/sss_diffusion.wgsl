// Screen-space separable RGB diffusion of the isolated diffuse-light layer.
// All lighting is linear HDR. No emissive, GGX or SSR enters the filter.
#import "common.wgsl"

@group(1) @binding(0) var sss_input: texture_2d<f32>;
@group(1) @binding(1) var sss_normal: texture_2d<f32>;
@group(1) @binding(2) var sss_depth: texture_depth_2d;
@group(1) @binding(3) var sss_object_mask: texture_2d<u32>;
@group(1) @binding(4) var sss_profile: texture_2d<u32>;

// Shared spectral shape; each pixel supplies its own radius in metres.
const SSS_MAX_RADIUS_PIXELS: f32 = 48.0;
const SSS_TAPS: i32 = 4;
const SSS_RGB_SIGMA: vec3f = vec3f(0.50, 0.26, 0.13);
const SSS_OBJECT_BITS: u32 = 0x01fffffeu; // stable object hash, excluding flags

fn sss_uv(p: vec2i, dims: vec2i) -> vec2f {
    return (vec2f(p) + vec2f(0.5)) / vec2f(dims);
}

fn sss_filter(p: vec2i, axis: vec2i) -> vec4f {
    let center = textureLoad(sss_input, p, 0);
    if (center.a <= 0.0) { return vec4f(0.0); }
    let dims = vec2i(textureDimensions(sss_input));
    let depth = textureLoad(sss_depth, p, 0);
    if (depth >= 1.0) { return vec4f(0.0); }
    let center_pos = view_pos(sss_uv(p, dims), depth);
    let center_n = g1_normal(textureLoad(sss_normal, p, 0));
    let center_id = textureLoad(sss_object_mask, p, 0).r & SSS_OBJECT_BITS;
    // Orthographic and perspective use the same vertical world-to-pixel
    // scale, except perspective is additionally divided by view depth.
    let half_height = frame.fog.z * select(max(-center_pos.z, 1e-4), 1.0, frame.gi_accum.w > 0.5);
    let profile = unpack_sss_profile(textureLoad(sss_profile, p, 0), center.a);
    let radius = max(profile.radius, 1e-5);
    let radius_px = min(profile.radius * f32(dims.y) / max(2.0 * half_height, 1e-5), SSS_MAX_RADIUS_PIXELS);
    if (radius_px < 1.0) { return center; }

    var sum = center.rgb;
    var norm = vec3f(1.0);
    for (var i = -SSS_TAPS; i <= SSS_TAPS; i++) {
        if (i == 0) { continue; }
        let t = f32(i) / f32(SSS_TAPS);
        let offset = i32(round(t * radius_px));
        if (offset == 0) { continue; }
        let q = p + axis * offset;
        if (any(q < vec2i(0)) || any(q >= dims)) { continue; }
        let sample_mask = textureLoad(sss_object_mask, q, 0).r;
        if ((sample_mask & SSS_OBJECT_BITS) != center_id) { continue; }
        let sample_light = textureLoad(sss_input, q, 0);
        if (sample_light.a <= 0.0) { continue; }
        let sample_depth = textureLoad(sss_depth, q, 0);
        if (sample_depth >= 1.0) { continue; }

        let delta = view_pos(sss_uv(q, dims), sample_depth) - center_pos;
        let sample_n = g1_normal(textureLoad(sss_normal, q, 0));
        // Reject unrelated layers and sharp creases without rejecting a
        // smooth curved surface just because its view-space Z changes.
        let plane_distance = abs(dot(center_n, delta));
        let plane_radius = select(radius, min(radius, profile.thickness), profile.thickness > 0.0);
        let plane_gate = 1.0 - smoothstep(0.12, 0.65, plane_distance / max(plane_radius, 1e-5));
        let normal_gate = smoothstep(0.25, 0.85, dot(center_n, sample_n));
        let distance_gate = 1.0 - smoothstep(1.0, 1.5, length(delta) / radius);
        let mask_gate = min(center.a, sample_light.a) / max(center.a, sample_light.a);
        let x = vec3f(abs(f32(offset)) / radius_px) / SSS_RGB_SIGMA;
        let w = exp(-0.5 * x * x) * plane_gate * normal_gate * distance_gate * mask_gate;
        sum += sample_light.rgb * w;
        norm += w;
    }
    return vec4f(sum / norm, center.a);
}

@fragment
fn fs_sss_horizontal(in: VsOut) -> @location(0) vec4f {
    return sss_filter(vec2i(in.pos.xy), vec2i(1, 0));
}

struct SssComposite {
    @location(0) additive: vec4f,
    @location(1) forward_filtered: vec4f,
}
fn sss_vertical(in: VsOut) -> SssComposite {
    let scattered = sss_filter(vec2i(in.pos.xy), vec2i(0, 1));
    let profile = unpack_sss_profile(textureLoad(sss_profile, vec2i(in.pos.xy), 0), scattered.a);
    let weighted = scattered.rgb * scattered.a * profile.color;
    return SssComposite(vec4f(weighted, 0.0), vec4f(weighted, scattered.a));
}

// Most frames only need an additive color, not a retained second render target.
@fragment fn fs_sss_vertical_composite(in: VsOut) -> @location(0) vec4f {
    return sss_vertical(in).additive;
}
@fragment fn fs_sss_vertical_retain(in: VsOut) -> SssComposite {
    return sss_vertical(in);
}
