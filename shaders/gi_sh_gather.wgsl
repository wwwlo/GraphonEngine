// Shared edge-aware reconstruction of signed SH coefficients.
// The caller provides filtered_* textures and the opaque surface guide.
#import "common.wgsl"
#import "gi_sh_mrt.wgsl"

struct GiShGather {
    sh: ShL1Irradiance,
    valid: bool,
    confidence: f32,
    sample_count: f32,
    fresh_fraction: f32,
}

fn gi_sh_filtered_load(p: vec2i) -> GiShMrt {
    return GiShMrt(textureLoad(filtered_l00, p, 0), textureLoad(filtered_y, p, 0),
        textureLoad(filtered_z, p, 0), textureLoad(filtered_x, p, 0));
}

fn gi_sh_gather(uv: vec2f, z: f32, n: vec3f, mask: u32, nearest: bool) -> GiShGather {
    let dims = vec2i(textureDimensions(filtered_l00));
    let coord = uv * vec2f(dims) - 0.5;
    let base = vec2i(floor(coord));
    let f = fract(coord);

    let tolerance = max(0.06, z * 0.04);
    var sum: ShL1Irradiance;
    var total = 0.0;
    var confidence_sum = 0.0;
    var count_sum = 0.0;
    var fresh_sum = 0.0;
    for (var y = 0; y < 2; y++) {
        for (var x = 0; x < 2; x++) {
            let p = base + vec2i(x, y);
            if any(p < vec2i(0)) || any(p >= dims) { continue; }
            if nearest && any(p != vec2i(floor(coord + 0.5))) { continue; }
            let surface = textureLoad(filtered_geometry, p, 0);
            if surface.w == 0u || surface.z != mask { continue; }
            let tap_z = bitcast<f32>(surface.x);
            let dz = abs(tap_z - z) / tolerance;
            if !(tap_z > 0.0 && dz < 1.0) { continue; }
            // Normal guidance is deliberately softer than the spatial
            // denoiser: normal maps can rotate n inside a single GI texel.
            let agreement = dot(n, oct_decode(unpack2x16unorm(surface.y)));
            if !(agreement > 0.0) { continue; }
            let packed = gi_sh_filtered_load(p);
            if !gi_sh_valid(packed) { continue; }
            let bilinear = select(1.0 - f.x, f.x, x == 1) * select(1.0 - f.y, f.y, y == 1);
            let w = select(bilinear, 1.0, nearest) * (1.0 - dz) * (1.0 - dz)
                * mix(0.1, 1.0, agreement * agreement) * mix(0.5, 1.0, packed.l1_y.a);
            let sh = gi_sh_unpack(packed);
            for (var i = 0u; i < 4u; i++) {
                sum.coeff[i] += sh.coeff[i] * w;
            }
            total += w;
            confidence_sum += packed.l1_y.a * w;
            count_sum += packed.l00.a * w;
            fresh_sum += select(0.0, w, surface.w == 1u);
        }
    }
    if total > 1e-6 {
        for (var i = 0u; i < 4u; i++) { sum.coeff[i] /= total; }
        return GiShGather(sum, true, clamp(confidence_sum / total, 0.0, 1.0), count_sum / total, fresh_sum / total);
    }
    var empty: GiShGather;
    return empty;
}
