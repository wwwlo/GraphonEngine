// Stage 5: one 3x3 cross-bilateral filter at GI resolution, after temporal
// commit. All four signed SH bands share one normalized weight per tap.
// Inputs are the unfiltered temporal history and its matching geometry.
#import "common.wgsl"
#import "gi_sh_mrt.wgsl"

const SH_SPATIAL_NORMAL_MIN: f32 = 0.85;
const SH_SPATIAL_DEPTH_ABS: f32 = 0.06;
const SH_SPATIAL_DEPTH_REL: f32 = 0.04;

@group(1) @binding(0) var history_l00: texture_2d<f32>;
@group(1) @binding(1) var history_y: texture_2d<f32>;
@group(1) @binding(2) var history_z: texture_2d<f32>;
@group(1) @binding(3) var history_x: texture_2d<f32>;
@group(1) @binding(4) var geometry: texture_2d<u32>;

fn spatial_load(p: vec2i) -> GiShMrt {
    return GiShMrt(textureLoad(history_l00, p, 0), textureLoad(history_y, p, 0),
        textureLoad(history_z, p, 0), textureLoad(history_x, p, 0));
}

fn spatial_valid_depth(z: f32) -> bool {
    return z > 0.0 && z < 1e20;
}

@fragment
fn fs_gi_sh_spatial(in: VsOut) -> GiShMrt {
    var empty: GiShMrt;
    let dims = vec2i(textureDimensions(history_l00));
    let p = clamp(vec2i(in.pos.xy), vec2i(0), dims - 1);
    let center_surface = textureLoad(geometry, p, 0);
    // Never invent GI at background/invalid centers.
    if center_surface.w == 0u { return empty; }
    let depth = bitcast<f32>(center_surface.x);
    if !spatial_valid_depth(depth) { return empty; }
    let center = spatial_load(p);
    if !gi_sh_valid(center) { return empty; }
    let normal = oct_decode(unpack2x16unorm(center_surface.y));
    let tolerance = max(SH_SPATIAL_DEPTH_ABS, depth * SH_SPATIAL_DEPTH_REL);
    let center_confidence = center.l1_y.a;
    // Trust converged centers more. Fresh/disoccluded pixels receive more
    // spatial support, but their temporal count/confidence stays unchanged.
    let center_weight = 1.0 + 2.0 * center_confidence;
    let center_sh = gi_sh_unpack(center);
    var sum = center_sh;
    for (var i = 0u; i < 4u; i++) {
        sum.coeff[i] *= center_weight;
    }
    var total = center_weight;

    for (var dy = -1; dy <= 1; dy++) {
        for (var dx = -1; dx <= 1; dx++) {
            if dx == 0 && dy == 0 { continue; }
            let q = p + vec2i(dx, dy);
            // Do not clamp out-of-bounds taps (duplicate edge samples).
            if any(q < vec2i(0)) || any(q >= dims) { continue; }
            let surface = textureLoad(geometry, q, 0);
            if surface.w == 0u || surface.z != center_surface.z { continue; }
            let z = bitcast<f32>(surface.x);
            if !spatial_valid_depth(z) { continue; }
            let depth_delta = abs(z - depth) / tolerance;
            if depth_delta >= 1.0 { continue; }
            let n = oct_decode(unpack2x16unorm(surface.y));
            let agreement = dot(normal, n);
            if !(agreement > SH_SPATIAL_NORMAL_MIN) { continue; }
            let tap = spatial_load(q);
            if !gi_sh_valid(tap) { continue; }

            // Gaussian-like spatial kernel [1 2 1; 2 4 2; 1 2 1]/4,
            // compact depth/normal ramps, soft confidence weighting.
            let distance_weight = select(0.25, 0.5, dx == 0 || dy == 0);
            let depth_weight = (1.0 - depth_delta) * (1.0 - depth_delta);
            let normal_weight = smoothstep(SH_SPATIAL_NORMAL_MIN, 1.0, agreement);
            let confidence_weight = mix(0.25, 1.0, tap.l1_y.a);
            let weight = distance_weight * depth_weight * normal_weight * confidence_weight;
            let sample_sh = gi_sh_unpack(tap);
            for (var i = 0u; i < 4u; i++) {
                sum.coeff[i] += sample_sh.coeff[i] * weight;
            }
            total += weight;
        }
    }
    // Preserve exact center on isolated geometry; never clamp negative bands.
    if total <= center_weight { return center; }
    for (var i = 0u; i < 4u; i++) {
        sum.coeff[i] /= total;
    }
    let strength = mix(1.0, 0.35, center_confidence);
    let filtered = sh_l1_lerp(center_sh, sum, strength);
    return gi_sh_pack(filtered, center.l00.a, center_confidence);
}
