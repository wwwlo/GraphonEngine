// Test the *receiver*, before any wave/UV distortion. Never clip reflected
// geometry against this rectangle: it may be far outside the mirror itself.
fn sg_planar_receiver_enabled(object: Object, world: vec3f) -> f32 {
    let enabled = sg_planar_enabled(object);
    let layer = sg_planar_layer(object);
    if enabled <= 0.5 || planar_params.captures[layer].bounded == 0u { return enabled; }
    let rows = planar_params.bounds[layer];
    let p = vec4f(world, 1.0);
    let xz = vec2f(dot(rows[0], p), dot(rows[1], p));
    return select(0.0, enabled, all(abs(xz) <= vec2f(0.5)));
}
