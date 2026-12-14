// Resolve the transparent HDR layer plus weighted blended OIT.
// Sorted transparency writes composed_hdr directly and leaves the OIT targets
// at their neutral clears, so the same resolve path serves both modes.
@group(0) @binding(0) var composed_hdr: texture_2d<f32>;
@group(0) @binding(1) var oit_accum: texture_2d<f32>;
@group(0) @binding(2) var oit_reveal: texture_2d<f32>;
@group(0) @binding(3) var oit_additive: texture_2d<f32>;

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((vi << 1u) & 2u), f32(vi & 2u));
    return vec4f(uv * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn fs_main(@builtin(position) position: vec4f) -> @location(0) vec4f {
    let size = vec2i(textureDimensions(composed_hdr));
    let coord = clamp(vec2i(position.xy), vec2i(0), size - vec2i(1));

    let base = textureLoad(composed_hdr, coord, 0);
    let accum = textureLoad(oit_accum, coord, 0);
    let reveal = clamp(textureLoad(oit_reveal, coord, 0).r, 0.0, 1.0);
    let additive = textureLoad(oit_additive, coord, 0).rgb;

    let alpha = 1.0 - reveal;
    let weighted = select(vec3f(0.0), accum.rgb / max(accum.a, 1e-5), accum.a > 1e-5);
    let rgb = base.rgb * reveal + weighted * alpha + additive;
    return vec4f(rgb, base.a);
}
