// Copy the fully composed transparent HDR layer into the final fogged target.
// Sampling is point-exact: same dimensions, no extra filtering/tonemapping.
@group(0) @binding(0) var composed_hdr: texture_2d<f32>;

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((vi << 1u) & 2u), f32(vi & 2u));
    return vec4f(uv * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn fs_main(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let size = vec2i(textureDimensions(composed_hdr));
    let coord = clamp(vec2i(position.xy), vec2i(0), size - vec2i(1));
    return textureLoad(composed_hdr, coord, 0);
}
