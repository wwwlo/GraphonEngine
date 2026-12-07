// Shared scalar and HDR denoising mathematics. No resource bindings.
const DENOISE_KERNEL: array<f32,5> = array<f32,5>(1.0,4.0,6.0,4.0,1.0);

fn denoise_luma(rgb: vec3f) -> f32 {
    return dot(rgb, vec3f(0.2126,0.7152,0.0722));
}
fn denoise_variance(mean: f32, second: f32) -> f32 {
    return max(second-mean*mean,0.0);
}
// E[(X+Y)/2]^2 - E[(X+Y)/2]^2_mean, including covariance.
fn denoise_pair_variance(m: vec2f, second: vec2f, cross: f32) -> f32 {
    let v = max(second-m*m,vec2f(0.0));
    let bound = sqrt(v.x*v.y);
    let covariance = clamp(cross-m.x*m.y,-bound,bound);
    return max(0.25*(v.x+v.y+2.0*covariance),0.0);
}
// Ideal antithetic Bernoulli thresholds u and 1-u at equal coverage.
fn denoise_coverage_variance(alpha: f32, paired: bool) -> f32 {
    let a = clamp(alpha,0.0,1.0);
    let m = min(a,1.0-a);
    return select(a*(1.0-a),m*(0.5-m),paired);
}
fn denoise_budget(noise: f32) -> u32 {
    var budget=0u;
    if noise>0.0005 { budget=1u; }
    if noise>0.002 { budget=2u; }
    if noise>0.015 { budget=3u; }
    if noise>0.05 { budget=4u; }
    if noise>0.12 { budget=5u; }
    return budget;
}
fn denoise_kernel(x: i32,y: i32) -> f32 {
    return DENOISE_KERNEL[u32(x+2)]*DENOISE_KERNEL[u32(y+2)];
}
fn denoise_signal_weight(delta: f32, variance: f32, sensitivity: f32, floor_phi: f32) -> f32 {
    return exp(-abs(delta)/max(floor_phi+sensitivity*sqrt(max(variance,0.0)),1e-6));
}
fn denoise_normal_weight(agreement: f32, power: f32) -> f32 {
    return pow(clamp(agreement,0.0,1.0),power);
}

struct DenoisePairStats {
    sum: vec2f,
    square: vec2f,
    cross: f32,
    count: f32,
}
fn denoise_pair_add(m: DenoisePairStats, s: vec2f) -> DenoisePairStats {
    return DenoisePairStats(m.sum+s,m.square+s*s,m.cross+s.x*s.y,m.count+1.0);
}
fn denoise_pair_estimate(m: DenoisePairStats, fallback: f32) -> f32 {
    if m.count<4.0 {return fallback;}
    let n=m.count;
    return denoise_pair_variance(m.sum/n,m.square/n,m.cross/n);
}
