// World-space curtains. Position and advection are in metres, pattern in km.
// A broad, folded sheet carries narrow field-aligned rays of uneven brightness.
fn aurora_curtain(xz: vec2f, drift: f32, height: f32) -> f32 {
    let p = (xz - vec2f(drift, 0.)) * 0.001;
    let x = p.x + 7. * sin(p.y * 0.071) + 2. * sin(p.y * 0.22 + p.x * 0.13);
    let wave = 24. * sin(x * 0.038 + p.y * 0.012) + 9. * sin(x * 0.106) + 2.6 * sin(x * 0.29);
    let offset = p.y + wave + 4. * height + 12. * sin(p.y * 0.026 + p.x * 0.011);
    let band = offset - 122. * round(offset / 122.);
    let width = 3.2 + 5. * height;
    let edge = band / width;
    let rays = 0.65 + 0.22 * sin(x * 1.15 + 2. * sin(x * 0.51)) + 0.13 * sin(x * 2.8);
    let glow = (0.56 + 0.44 * sin(0.074 * p.x + 0.023 * p.y))
             * (0.68 + 0.32 * sin(0.036 * p.x - 0.051 * p.y));
    return glow * rays * (exp(-edge * edge) + 0.18 * exp(-0.09 * edge * edge));
}

fn aurora_flat(dir: vec3f, eye_height: f32, emission: vec4f, ribbons: vec4f) -> vec3f {
    if emission.w != 1. || dir.y <= 0. || ribbons.z <= eye_height { return vec3f(0.); }
    let distance = (ribbons.z - eye_height) / max(dir.y, 0.04);
    let point = ribbons.xy + dir.xz * distance;
    let strength = aurora_curtain(point, ribbons.w, 0.);
    let fade = smoothstep(0.16, 0.46, dir.y) * smoothstep(0., 1000., ribbons.z - eye_height);
    return emission.rgb * (strength * fade);
}
