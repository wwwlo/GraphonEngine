// Directional SH full-resolution reconstruction. The caller supplies the
// FINAL GBuffer normal, depth and mask, not the low-resolution ray normal.
#import "common.wgsl"
#import "gi_sh_mrt.wgsl"
#import "gi_sh_gather.wgsl"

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

fn gi_sh_reconstruct(uv: vec2f, z: f32, n: vec3f, mask: u32, nearest: bool) -> GiShResolve {
    let gathered = gi_sh_gather(uv, z, n, mask, nearest);
    return GiShResolve(sh_l1_evaluate(gathered.sh, n), gathered.valid, gathered.confidence);
}

// SH stores E, unlike legacy RGB GI which already stores E/pi.
// Lambert diffuse reflectance includes dielectric F0 energy compensation.
// No specular, no exposure, no intermediate [0,1] HDR clamp.
fn gi_sh_diffuse(irradiance: vec3f, albedo: vec3f, metal: f32, ao: f32) -> vec3f {
    let reflectance = albedo * (0.96 * (1.0 - clamp(metal, 0.0, 1.0)));
    return max(irradiance, vec3f(0.0)) * (1.0 / SH_PI) * reflectance * mix(1.0, clamp(ao, 0.0, 1.0), 0.4);
}
