fn sg_contact_read(sun: texture_2d<f32>, locals: texture_2d<u32>, world: vec3f, index: f32) -> f32 {
    if (frame.shadows.x <= 0.0001) { return 1.0; }
    let clip = frame.view_proj * vec4f(world, 1.0);
    if (!(clip.w > 0.00001)) { return 1.0; }
    let ndc = clip.xyz / clip.w;
    let uv = vec2f(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    if (!all(uv >= vec2f(0.0)) || !all(uv < vec2f(1.0)) || ndc.z < 0.0 || ndc.z >= 1.0) { return 1.0; }
    if (index < 0.0) {
        return textureLoad(sun, vec2i(uv * vec2f(textureDimensions(sun))), 0).r;
    }
    if (!(index >= 0.0 && index < min(frame.params.w, 32.0))) { return 1.0; }
    let id = u32(index) + 1u;
    let entries = textureLoad(locals, vec2i(uv * vec2f(textureDimensions(locals))), 0);
    for (var i = 0u; i < 4u; i += 1u) {
        if ((entries[i] >> 8u) == id) { return f32(entries[i] & 255u) / 255.0; }
    }
    return 1.0;
}
