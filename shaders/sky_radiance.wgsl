// Shared by renderer shaders and the independent APV baker. Linear scene radiance.
fn sky_gradient(dir: vec3f) -> vec3f {
    let t = pow(clamp(dir.y * 0.5 + 0.5, 0.0, 1.0), 0.65);
    return mix(vec3f(0.36, 0.40, 0.45), vec3f(0.08, 0.18, 0.36), t);
}

fn sky_texel(tex: texture_2d<f32>, smp: sampler, dir: vec3f) -> vec4f {
    let u = atan2(dir.z, dir.x) / 6.28318530718 + 0.5;
    let half_row = 0.5 / f32(textureDimensions(tex, 0).y);
    let v = clamp(acos(clamp(dir.y, -1.0, 1.0)) / 3.14159265359, half_row, 1.0 - half_row);
    return textureSampleLevel(tex, smp, vec2f(u, v), 0.0);
}

fn sky_sample_source(tex: texture_2d<f32>, smp: sampler, dir: vec3f, intensity: f32) -> vec3f {
    return sky_texel(tex, smp, dir).rgb * max(intensity, 0.0);
}
