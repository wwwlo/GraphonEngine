// Reproject the RGB irradiance estimate, not the final shaded image.
#import "common.wgsl"

@group(1) @binding(0) var current: texture_2d<f32>;
@group(1) @binding(1) var history: texture_2d<f32>;
@group(1) @binding(2) var depth_tex: texture_depth_2d;
@group(1) @binding(3) var normal_tex: texture_2d<f32>;
@group(1) @binding(4) var mask_tex: texture_2d<u32>;
@group(1) @binding(5) var velocity_tex: texture_2d<f32>;
@group(1) @binding(6) var guide_tex: texture_2d<u32>;

const RGB_NORMAL_MIN: f32 = 0.90;
const RGB_MIN_FOOTPRINT: f32 = 0.25;
struct Resolve {
    @location(0) rgb: vec4f,
    @location(1) guide: vec2u,
}

@fragment
fn fs_rgb_temporal(in: VsOut) -> Resolve {
    let p = vec2i(in.pos.xy);
    let sample = textureLoad(current, p, 0);
    var out = Resolve(sample, vec2u(0));
    if !(sample.a == 1.0 && all(abs(sample.rgb) <= vec3f(65504.0))) { return out; }

    let dims = vec2i(textureDimensions(current));
    let full = vec2i(textureDimensions(depth_tex));
    let px = clamp(vec2i((vec2f(p) + 0.5) * vec2f(full) / vec2f(dims)), vec2i(0), full - 1);
    let d = textureLoad(depth_tex, px, 0);
    let z = linear_depth(d);
    let n = g1_normal_world(textureLoad(normal_tex, px, 0));
    if !(d >= 0.0 && d < 1.0 && z > 0.0 && z <= 65504.0 && all(abs(n) <= vec3f(1.01))) { return out; }
    let mask = textureLoad(mask_tex, px, 0).x;
    // Float16 view depth + oct8 world normal, then the entire uint32 surface mask.
    let packed_normal = pack4x8unorm(vec4f(oct_encode(n), 0, 0)) << 16u;
    out.guide = vec2u(pack2x16float(vec2f(z, 0.0)) | packed_normal, mask);
    if frame.gi_accum.y > 0.5 { return out; }

    // Motion is current minus previous NDC. Apply it to the GI lattice once.
    let delta = textureLoad(velocity_tex, px, 0).xy * vec2f(0.5, -0.5) * vec2f(dims);
    let pos = vec2f(p) - delta;
    if !(all(pos >= vec2f(-0.5)) && all(pos < vec2f(dims) - 0.5)) { return out; }
    let uv = (vec2f(px) + 0.5) / vec2f(full);
    let world = frame.inv_view_proj * vec4f(uv * vec2f(2, -2) + vec2f(-1, 1), d, 1.0);
    let prev = frame.prev_view_proj * world;
    if !(world.w > 0 && prev.w > 0) { return out; }
    // Reject inconsistent coverage/deformation motion rather than dragging
    // lighting along an alpha-tested leaf or foreground SG silhouette.
    let camera_prev_uv = (prev.xy / prev.w) * vec2f(0.5, -0.5) + 0.5;
    let camera_delta = (uv - camera_prev_uv) * vec2f(dims);
    if (mask & (MASK_BIT_FORWARD | MASK_BIT_ALPHA_HASH)) != 0u && length(delta - camera_delta) > 0.5 {
        return out;
    }
    let ndc_z = prev.z / prev.w;
    if !(ndc_z >= 0.0 && ndc_z < 1.0) { return out; }
    let expected = linear_depth(ndc_z);
    let tolerance = max(0.04, expected * 0.025);

    let base = vec2i(floor(pos));
    let f = fract(pos);
    var h = vec4f(0);
    var w = 0.0;
    for (var y = 0; y < 2; y++) {
        for (var x = 0; x < 2; x++) {
            let q = base + vec2i(x, y);
            let b = select(1.0 - f.x, f.x, x == 1) * select(1.0 - f.y, f.y, y == 1);
            if b <= 0 || any(q < vec2i(0)) || any(q >= dims) { continue; }
            let g = textureLoad(guide_tex, q, 0).xy;
            let old_z = unpack2x16float(g.x & 65535u).x;
            if !(g.y == mask && old_z > 0.0 && abs(old_z - expected) <= tolerance) { continue; }
            if !(dot(n, oct_decode(unpack4x8unorm(g.x >> 16u).xy)) >= RGB_NORMAL_MIN) { continue; }
            let tap = textureLoad(history, q, 0);
            if !(tap.w >= 1.0 && tap.w <= 32.0 && all(abs(tap.rgb) <= vec3f(65504.0))) { continue; }
            h += tap * b;
            w += b;
        }
    }
    if w < RGB_MIN_FOOTPRINT { return out; }
    h /= w;
    // Cap lag on moving receivers. Also reduce confidence for small surviving
    // footprints without dropping a completely valid stationary center tap.
    let cap = mix(32.0, 12.0, clamp(length(delta), 0.0, 1.0));
    let count = min(1.0 + h.w * w, cap);
    out.rgb = vec4f(mix(h.rgb, sample.rgb, 1.0 / count), count);
    return out;
}
