// Resolve back-to-front, alpha-composited velocity moments into the TAA
// RG16F velocity target. The velocity attachment is blended with this output:
// accumulated transparent coverage * normalized velocity + (1-a) * opaque.
@group(0) @binding(0) var motion_layers: texture_2d<f32>;

@vertex
fn vs_main(@builtin(vertex_index) vertex_id: u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((vertex_id << 1u) & 2u), f32(vertex_id & 2u));
    return vec4f(uv * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn fs_main(@builtin(position) pixel: vec4f) -> @location(0) vec4f {
    let layer = textureLoad(motion_layers, vec2i(pixel.xy), 0);
    let coverage = clamp(layer.a, 0.0, 1.0);
    let velocity = select(vec2f(0.0), layer.xy / max(coverage, 0.00001), coverage > 0.0);
    // SrcAlpha/OneMinusSrcAlpha blends velocity against opaque TAA motion.
    return vec4f(velocity, 0.0, coverage);
}
