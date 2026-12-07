// Six atlas slots (not cluster indices). Visibility bytes + valid bits,
// representative device depth and world normal for safe lighting lookup.
#import "common.wgsl"
@group(1) @binding(0) var light0: texture_2d<f32>;
@group(1) @binding(1) var light1: texture_2d<f32>;
@group(1) @binding(2) var light2: texture_2d<f32>;
@group(1) @binding(3) var light3: texture_2d<f32>;
@group(1) @binding(4) var light4: texture_2d<f32>;
@group(1) @binding(5) var light5: texture_2d<f32>;
@group(1) @binding(6) var full_depth: texture_depth_2d;
@group(1) @binding(7) var full_normal: texture_2d<f32>;
@group(1) @binding(8) var<uniform> pack_params: vec4u;
fn byte_at(tex: texture_2d<f32>, p: vec2i) -> u32 {
    return u32(round(clamp(textureLoad(tex, p, 0).r, 0.0, 1.0) * 255.0));
}
@fragment
fn fs_local_pack(in: VsOut) -> @location(0) vec4u {
    let dims = vec2i(textureDimensions(full_depth));
    let work = vec2i(textureDimensions(light0));
    let p = clamp(vec2i(in.uv * vec2f(work)), vec2i(0), work - vec2i(1));
    // Use the source texel's actual receiver (also when quarter-resolution
    // is packed into the fixed half-resolution lighting mask).
    let receiver = min(vec2i((vec2f(p) + 0.5) * vec2f(dims) / vec2f(work)), dims - vec2i(1));
    let d = textureLoad(full_depth, receiver, 0);
    if d >= 1.0 { return vec4u(0); }
    let a = byte_at(light0, p) | (byte_at(light1, p) << 8u)
        | (byte_at(light2, p) << 16u) | (byte_at(light3, p) << 24u);
    let b = byte_at(light4, p) | (byte_at(light5, p) << 8u)
        | (((1u << pack_params.x) - 1u) << 16u);
    let n = g1_normal_world(textureLoad(full_normal, receiver, 0));
    return vec4u(a, b, bitcast<u32>(d), pack2x16unorm(oct_encode(n)));
}
