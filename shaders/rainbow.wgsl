// Primary bow in linear HDR. Red is on the outside of the antisolar cone.
// Moisture is a manual density, with an effective optical path of a few hundred metres.
fn rainbow(dir: vec3f, sun: vec3f, moisture: f32, energy: f32, visibility: f32, meters: f32) -> vec3f {
    let cosine = dot(dir, -sun);
    if cosine < 0.71 || cosine > 0.79 || dir.y <= 0. || sun.y <= 0. {
        return vec3f(0.);
    }
    let angle = degrees(acos(cosine));
    let offset = (vec3f(angle) - vec3f(42.0, 41.15, 40.35)) / vec3f(0.63, 0.57, 0.66);
    let bands = exp(-offset * offset);
    let spectrum = bands + vec3f(0.19, 0.0, 0.0) * bands.b;
    let path = 1. - exp(-max(meters - 2., 0.) * 0.004);
    let horizon = smoothstep(0., 0.04, dir.y) * smoothstep(0., 0.06, sun.y);
    return spectrum * (0.055 * energy * visibility * moisture * path * horizon);
}
