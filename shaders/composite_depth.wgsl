// P0 TransparentDepth: composite depth without re-rasterizing any geometry.
// Screen-space opaque algorithms continue reading the independent rt.depth.
// Depth32Float uses standard-Z: smaller values are closer; 1.0 is far.
@group(0) @binding(0) var opaque_depth: texture_depth_2d;
@group(0) @binding(1) var transparent_depth: texture_depth_2d;

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((vi << 1u) & 2u), f32(vi & 2u));
    return vec4f(uv * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn fs_main(@builtin(position) position: vec4f) -> @builtin(frag_depth) f32 {
    let dimensions = vec2i(textureDimensions(opaque_depth));
    let coord = clamp(vec2i(position.xy), vec2i(0), dimensions - vec2i(1));
    let opaque = textureLoad(opaque_depth, coord, 0);
    let transparent = textureLoad(transparent_depth, coord, 0);
    return min(opaque, transparent);
}
