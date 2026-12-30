// Material selection is an integer 1..4. Zero or inactive records sample nothing.
fn sg_planar_slot(object: Object) -> u32 {
    let code = object.normal_mat[3].w;
    if !(code >= 1.0 && code <= 4.0 && code == floor(code)) { return 0u; }
    return u32(code);
}
fn sg_planar_layer(object: Object) -> u32 {
    return max(1u, sg_planar_slot(object)) - 1u;
}
fn sg_planar_vp(object: Object) -> mat4x4f {
    return planar_params.captures[sg_planar_layer(object)].view_proj;
}
fn sg_planar_enabled(object: Object) -> f32 {
    return select(0.0, planar_params.captures[sg_planar_layer(object)].enabled, sg_planar_slot(object) != 0u);
}
fn sg_planar_mip(layer: u32, size: vec2u, uv: vec2f, lod: u32) -> vec4f {
    let source_size = vec2f(max(size >> vec2u(lod), vec2u(1u)));
    let atlas_size = vec2f(textureDimensions(planar_reflect_tex, lod));
    let coord = clamp(uv * source_size, vec2f(0.5), source_size - vec2f(0.5)) / atlas_size;
    return textureSampleLevel(planar_reflect_tex, material_sampler, coord, i32(layer), f32(lod));
}
fn sg_planar_sample(object: Object, uv: vec2f, roughness: f32) -> vec4f {
    let layer = sg_planar_layer(object);
    let capture = planar_params.captures[layer];
    if sg_planar_slot(object) == 0u || capture.enabled <= 0.5 || capture.mip_count == 0u {
        return vec4f(0.0);
    }
    let last = min(capture.mip_count, textureNumLevels(planar_reflect_tex)) - 1u;
    let lod = clamp(roughness, 0.0, 1.0) * f32(last);
    if all(capture.size == textureDimensions(planar_reflect_tex, 0)) {
        return textureSampleLevel(planar_reflect_tex, material_sampler, uv, i32(layer), lod);
    }
    let first = u32(lod);
    let a = sg_planar_mip(layer, capture.size, uv, first);
    if f32(first) == lod { return a; }
    return mix(a, sg_planar_mip(layer, capture.size, uv, min(last, first + 1u)), fract(lod));
}
