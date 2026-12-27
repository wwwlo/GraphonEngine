// Cell average of the legacy emissive sphere's density 1-r²/R². Integrate
// the clipped chord exactly: eight fixed taps could miss a small far sphere.
fn fog_sphere_coverage(sphere: vec4f, start: vec3f, axis: vec3f, length_m: f32) -> f32 {
    let delta = sphere.xyz - start;
    let along = dot(delta, axis);
    let lateral = delta - along * axis;
    let radius = max(sphere.w, 1e-4);
    let chord2 = radius * radius - dot(lateral, lateral);
    if chord2 <= 0. { return 0.; }
    let half_chord = sqrt(chord2);
    let lo = max(-half_chord, -along);
    let hi = min( half_chord, length_m - along);
    if hi <= lo { return 0.; }
    let mean = (chord2 - (lo*lo + lo*hi + hi*hi)/3.) / (radius*radius);
    return clamp((hi-lo)/length_m * mean, 0., 1.);
}
