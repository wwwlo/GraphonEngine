// Late opaque receivers only. Direct views of the current CSM channel.
@group(3) @binding(12) var sg_vgsf_moments: texture_2d<f32>;
@group(3) @binding(13) var sg_vgsf_guide: texture_2d<u32>;
@group(3) @binding(14) var sg_vgsf_penumbra_tex: texture_2d<f32>;
@group(3) @binding(15) var sg_vgsf_raw_tex: texture_2d<f32>;
@group(3) @binding(16) var sg_vgsf_final_tex: texture_2d<f32>;

// Return an invalid coordinate for missing history, offscreen positions,
// or geometry which does not match the main camera's opaque receiver.
fn sg_vgsf_pixel(world: vec3f) -> vec2i {
    let clip = frame.view_proj * vec4f(world, 1.0);
    if !(clip.w > 1e-5) { return vec2i(-1); }
    let ndc = clip.xyz / clip.w;
    let uv = vec2f(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    if !all(uv >= vec2f(0.0)) || !all(uv < vec2f(1.0)) || !(ndc.z >= 0.0 && ndc.z < 1.0) { return vec2i(-1); }
    let dims = textureDimensions(sg_vgsf_moments);
    if any(dims != textureDimensions(sg_screen_depth)) { return vec2i(-1); }
    let p = vec2i(uv * vec2f(dims));
    let m = textureLoad(sg_vgsf_moments, p, 0);
    if m.w < 1.0 { return vec2i(-1); }
    let z = bitcast<f32>(textureLoad(sg_vgsf_guide, p, 0).x);
    if !(z >= 0.0 && z < 1.0) { return vec2i(-1); }
    let distance = linear_depth(ndc.z);
    if abs(linear_depth(z) - distance) > max(0.01, distance * 0.005) { return vec2i(-1); }
    return p;
}
fn sg_vgsf_raw(world: vec3f) -> f32 {
    let p = sg_vgsf_pixel(world);
    if p.x < 0 { return 1.0; }
    return textureLoad(sg_vgsf_raw_tex, p, 0).r;
}
fn sg_vgsf_variance(world: vec3f) -> f32 {
    let p = sg_vgsf_pixel(world);
    if p.x < 0 { return 0.0; }
    return textureLoad(sg_vgsf_moments, p, 0).z;
}
fn sg_vgsf_penumbra(world: vec3f) -> f32 {
    let p = sg_vgsf_pixel(world);
    if p.x < 0 { return 0.0; }
    return textureLoad(sg_vgsf_penumbra_tex, p, 0).y;
}
fn sg_vgsf_hit_distance(world: vec3f) -> f32 {
    let p = sg_vgsf_pixel(world);
    if p.x < 0 { return -1.0; }
    return textureLoad(sg_vgsf_penumbra_tex, p, 0).x;
}
fn sg_vgsf_confidence(world: vec3f) -> f32 {
    let p = sg_vgsf_pixel(world);
    if p.x < 0 { return 0.0; }
    return unpack2x16unorm(textureLoad(sg_vgsf_guide, p, 0).w).y;
}
fn sg_vgsf_final(world: vec3f) -> f32 {
    let p = sg_vgsf_pixel(world);
    if p.x < 0 { return -1.0; }
    return textureLoad(sg_vgsf_final_tex, p, 0).r;
}
