@group(1) @binding(0) var original: texture_2d<f32>;

@vertex fn vs_main(@builtin(vertex_index) i:u32) -> @builtin(position) vec4f {
    let v = array(vec2f(-1., -1.), vec2f(3., -1.), vec2f(-1., 3.));
    return vec4f(v[i], 0., 1.);
}

@fragment fn fs_original(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    return textureLoad(original, vec2i(pos.xy), 0);
}
