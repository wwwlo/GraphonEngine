// Unit-integral Henyey–Greenstein phase, per steradian. Both directions passed
// to the dot are reversed propagation directions (eye→sample, sample→light).
// Thus mu=+1 means looking towards the light, not towards its shadow.
// See PBRT 4e §11.3 (its both-outward vector convention has the opposite sign).
const FOG_INV_FOUR_PI: f32 = 0.07957747154594767;
fn hg_phase(mu: f32, anisotropy: f32) -> f32 {
    let g = clamp(anisotropy, -0.95, 0.95);
    let g2 = g * g;
    let d = 1.0 + g2 - 2.0 * g * clamp(mu, -1.0, 1.0);
    return FOG_INV_FOUR_PI * (1.0 - g2) / (d * sqrt(d));
}

// A damaged light record must not poison the participating medium.
fn fog_valid_sun(direction_and_intensity: vec4f, color: vec3f) -> bool {
    let len2 = dot(direction_and_intensity.xyz, direction_and_intensity.xyz);
    return len2 > 1e-12 && len2 < 1e20
        && direction_and_intensity.w > 0.0 && direction_and_intensity.w < 1e20
        && all(abs(color) < vec3f(1e20));
}

// Saturate finite radiance that exceeds the texture range. NaN (unordered
// comparison), negative extinction/radiance and -Inf all select neutral zero.
fn fog_finite_rgba16(value: vec4f) -> vec4f {
    return select(vec4f(0.), min(value, vec4f(65504.)), value >= vec4f(0.));
}

// Relative angular sensitivity of HG is bounded by 3|g|/(1-g²) per radian.
// For unit rays, angle <= (π/2) * chord. Give up history if the maximal
// radiance change is no longer small; extinction itself is view independent.
fn fog_phase_history_confidence(chord: f32, g: f32) -> f32 {
    let max_log_change = 4.712389 * abs(g) * chord / (1.0 - g * g);
    return 1.0 - smoothstep(0.03, 0.20, max_log_change);
}
