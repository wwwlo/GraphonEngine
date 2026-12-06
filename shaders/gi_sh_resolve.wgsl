// Directional SH full-resolution reconstruction. The caller supplies the
// FINAL GBuffer normal, depth and mask, not the low-resolution ray normal.
#import "common.wgsl"
#import "gi_sh_mrt.wgsl"

@group(2) @binding(0) var filtered_l00: texture_2d<f32>;
@group(2) @binding(1) var filtered_y: texture_2d<f32>;
@group(2) @binding(2) var filtered_z: texture_2d<f32>;
@group(2) @binding(3) var filtered_x: texture_2d<f32>;
@group(2) @binding(4) var filtered_geometry: texture_2d<u32>;
@group(2) @binding(5) var directional_sao: texture_2d<f32>;
@group(2) @binding(6) var directional_depth: texture_depth_2d;

struct GiShResolve {
    // Signed cosine-convolved irradiance E. Validity is independent of energy.
    irradiance: vec3f,
    valid: bool,
    confidence: f32,
}

fn gi_sh_filtered_load(p: vec2i) -> GiShMrt {
    return GiShMrt(textureLoad(filtered_l00, p, 0), textureLoad(filtered_y, p, 0),
        textureLoad(filtered_z, p, 0), textureLoad(filtered_x, p, 0));
}

fn gi_sh_reconstruct(uv: vec2f, z: f32, n: vec3f, mask: u32, nearest: bool) -> GiShResolve {
    let dims = vec2i(textureDimensions(filtered_l00));
    let coord = uv * vec2f(dims) - 0.5;
    let base = vec2i(floor(coord));
    let f = fract(coord);

    let tolerance = max(0.06, z * 0.04);
    var sum = vec3f(0.0);
    var total = 0.0;
    var confidence_sum = 0.0;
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
            // Evaluation is linear in coefficients: evaluate each tap with
            // the SAME final normal, then normalize; clamp only at resolve.
            sum += sh_l1_evaluate(gi_sh_unpack(packed), n) * w;
            total += w;
            confidence_sum += packed.l1_y.a * w;
        }
    }
    if total > 1e-6 {
        return GiShResolve(sum / total, true, clamp(confidence_sum / total, 0.0, 1.0));
    }
    return GiShResolve(vec3f(0.0), false, 0.0);
}

// SH stores E, unlike legacy RGB GI which already stores E/pi.
// Lambert diffuse reflectance includes dielectric F0 energy compensation.
// No specular, no exposure, no intermediate [0,1] HDR clamp.
fn gi_sh_diffuse(irradiance: vec3f, albedo: vec3f, metal: f32, ao: f32) -> vec3f {
    let reflectance = albedo * (0.96 * (1.0 - clamp(metal, 0.0, 1.0)));
    return max(irradiance, vec3f(0.0)) * (1.0 / SH_PI) * reflectance * mix(1.0, clamp(ao, 0.0, 1.0), 0.4);
}
