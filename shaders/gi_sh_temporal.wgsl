// Directional SH temporal accumulation at GI resolution. Coefficients and
// previous geometry are read from distinct textures, never from outputs.
#import "common.wgsl"
#import "gi_sh_mrt.wgsl"

const SH_HISTORY_NORMAL_MIN: f32 = 0.85;
const SH_HISTORY_DEPTH_REL: f32 = 0.025;
const SH_HISTORY_DEPTH_ABS: f32 = 0.04;

@group(1) @binding(0) var current_l00: texture_2d<f32>;
@group(1) @binding(1) var current_y: texture_2d<f32>;
@group(1) @binding(2) var current_z: texture_2d<f32>;
@group(1) @binding(3) var current_x: texture_2d<f32>;
@group(1) @binding(4) var history_l00: texture_2d<f32>;
@group(1) @binding(5) var history_y: texture_2d<f32>;
@group(1) @binding(6) var history_z: texture_2d<f32>;
@group(1) @binding(7) var history_x: texture_2d<f32>;
@group(1) @binding(8) var g_depth: texture_depth_2d;
@group(1) @binding(9) var g_normal: texture_2d<f32>;
@group(1) @binding(10) var g_mask: texture_2d<u32>;
@group(1) @binding(11) var g_velocity: texture_2d<f32>;
@group(1) @binding(12) var previous_geometry: texture_2d<u32>;
// x = full reset (mode/scene/camera cut/resize), other lanes reserved.
@group(1) @binding(13) var<uniform> temporal_params: vec4f;

struct TemporalOut {
    @location(0) l00: vec4f,
    @location(1) l1_y: vec4f,
    @location(2) l1_z: vec4f,
    @location(3) l1_x: vec4f,
    // x = linear view depth bits, y = packed world normal, z = full mask,
    // w = 1 fresh / 2 reprojected (zero means no valid surface).
    @location(4) geometry: vec4u,
}

fn temporal_pack(sh: GiShMrt, geometry: vec4u) -> TemporalOut {
    return TemporalOut(sh.l00, sh.l1_y, sh.l1_z, sh.l1_x, geometry);
}

fn load_current(p: vec2i, l00: vec4f) -> GiShMrt {
    return GiShMrt(l00, textureLoad(current_y, p, 0),
        textureLoad(current_z, p, 0), textureLoad(current_x, p, 0));
}

fn load_history(p: vec2i) -> GiShMrt {
    return GiShMrt(textureLoad(history_l00, p, 0), textureLoad(history_y, p, 0),
        textureLoad(history_z, p, 0), textureLoad(history_x, p, 0));
}

fn inside(p: vec2i, dims: vec2i) -> bool {
    return all(p >= vec2i(0)) && all(p < dims);
}

fn surface_pixel(p: vec2i, dims: vec2i, full: vec2i) -> vec2i {
    return clamp(vec2i((vec2f(p) + 0.5) * vec2f(full) / vec2f(dims)), vec2i(0), full - 1);
}

fn sh_luma(c: vec3f) -> f32 {
    return max(0.0, dot(c, vec3f(0.2126, 0.7152, 0.0722)));
}

// Conservative local bound on history energy. Only matching surfaces
// contribute; use a broad variance envelope for noisy one-ray estimates.
// Scale all bands/channels together to preserve the signed SH lobe.
fn history_energy_scale(p: vec2i, dims: vec2i, full: vec2i, depth: f32,
    normal: vec3f, mask: u32, current: GiShMrt, history: GiShMrt) -> f32 {
    let offsets = array<vec2i, 4>(vec2i(-1, 0), vec2i(1, 0), vec2i(0, -1), vec2i(0, 1));
    let center = sh_luma(current.l00.rgb);
    let history_luma = sh_luma(history.l00.rgb);
    // The local clamp upper bound is always >= max(0.05, 2*center).
    // If already inside it, neighbor depth/normal/mask reads cannot change
    // the result. Preserve the exact old estimator, especially dark taps.
    if history_luma <= max(0.05, center * 2.0) { return 1.0; }
    var sum = center;
    var sum_sq = center * center;
    var count = 1.0;
    for (var i = 0u; i < 4u; i++) {
        let q = p + offsets[i];
        if !inside(q, dims) { continue; }
        let v = textureLoad(current_l00, q, 0);
        if !(v.a >= 1.0 && all(abs(v) <= vec4f(65504.0))) { continue; }
        let px = surface_pixel(q, dims, full);
        let d = textureLoad(g_depth, px, 0);
        if d >= 1.0 || textureLoad(g_mask, px, 0).x != mask { continue; }
        if abs(linear_depth(d) - depth) > max(0.06, depth * 0.05) { continue; }
        let n = g1_normal_world(textureLoad(g_normal, px, 0));
        if !(dot(n, normal) >= SH_HISTORY_NORMAL_MIN) { continue; }
        let luma = sh_luma(v.rgb);
        sum += luma;
        sum_sq += luma * luma;
        count += 1.0;
    }
    if count < 3.0 { return 1.0; }
    let mean = sum / count;
    let sigma = sqrt(max(0.0, sum_sq / count - mean * mean));
    let upper = max(0.05, max(center * 2.0, mean * 2.0 + 3.0 * sigma));
    return min(1.0, upper / max(history_luma, 1e-5));
}

@fragment
fn fs_gi_sh_temporal(in: VsOut) -> TemporalOut {
    var empty: TemporalOut;
    let dims = vec2i(textureDimensions(current_l00));
    let p = clamp(vec2i(in.uv * vec2f(dims)), vec2i(0), dims - 1);
    let l00 = textureLoad(current_l00, p, 0);
    if !gi_sh_l00_valid(l00) { return empty; }
    let current = load_current(p, l00);
    if !gi_sh_valid(current) { return empty; }
    let full = vec2i(textureDimensions(g_depth));
    let px = surface_pixel(p, dims, full);
    let d = textureLoad(g_depth, px, 0);
    if !(d >= 0.0 && d < 1.0) { return empty; }
    let normal = g1_normal_world(textureLoad(g_normal, px, 0));
    let depth = linear_depth(d);
    if !(all(abs(normal) <= vec3f(1.01)) && depth > 0.0 && depth < 1e20) { return empty; }
    let mask = textureLoad(g_mask, px, 0).x;
    var geometry = vec4u(bitcast<u32>(depth), pack2x16unorm(oct_encode(normal)), mask, 1u);
    let fresh_count = current.l00.a;
    let fresh = temporal_pack(gi_sh_pack(gi_sh_unpack(current), fresh_count, clamp(fresh_count / 8.0, 0.0, 1.0)), geometry);
    if frame.gi_accum.x < 0.5 || temporal_params.x > 0.5 { return fresh; }

    // Motion vectors are NDC current-minus-previous, not UV offsets.
    let uv = (vec2f(px) + 0.5) / vec2f(full);
    let velocity = textureLoad(g_velocity, px, 0).xy;
    if !all(abs(velocity) < vec2f(4.0)) { return fresh; }
    let motion_uv = velocity * vec2f(0.5, -0.5);
    // Velocity includes the raster projection jitter in both clips. Apply it
    // once to the SH lattice, not to the rounded full-resolution guide pixel.
    // The guide pixel is still used for depth prediction below.
    let prev_uv = (vec2f(p) + 0.5) / vec2f(dims) - motion_uv;
    if !all(prev_uv >= vec2f(0.0)) || !all(prev_uv < vec2f(1.0)) { return fresh; }

    // Compare against depth predicted in the PREVIOUS camera, not current
    // linear depth. Object Z motion is conservatively rejected if the
    // previous depth cannot be explained by this static-world prediction.
    let ndc = vec2f(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    let world_h = frame.inv_view_proj * vec4f(ndc, d, 1.0);
    if !(abs(world_h.w) > 1e-8 && abs(world_h.w) < 1e20) { return fresh; }
    let prev_clip = frame.prev_view_proj * vec4f(world_h.xyz / world_h.w, 1.0);
    if !(prev_clip.w > 1e-8 && prev_clip.w < 1e20) { return fresh; }
    let prev_z = prev_clip.z / prev_clip.w;
    if !(prev_z >= 0.0 && prev_z < 1.0) { return fresh; }
    let expected_depth = linear_depth(prev_z);
    let tolerance = max(SH_HISTORY_DEPTH_ABS, expected_depth * SH_HISTORY_DEPTH_REL);

    // Reproject with a geometry-validated bilinear footprint. Selecting only
    // the nearest valid quarter-resolution texel makes the SH history jump
    // between unrelated Monte-Carlo estimates as the camera moves. Blend
    // compatible texels while rejecting disocclusions at every tap.
    // Integer center at zero motion, including odd render dimensions. Avoid
    // a UV round trip and its floating-point residual at stationary pixels.
    let sample_pos = vec2f(p) - motion_uv * vec2f(dims);
    let base = vec2i(floor(sample_pos));
    let fraction = fract(sample_pos);
    var history_l00_sum = vec4f(0.0);
    var history_y_sum = vec4f(0.0);
    var history_z_sum = vec4f(0.0);
    var history_x_sum = vec4f(0.0);
    var history_weight = 0.0;
    for (var y = 0; y < 2; y++) {
        for (var x = 0; x < 2; x++) {
            let q = base + vec2i(x, y);
            if !inside(q, dims) { continue; }
            let bilinear = select(1.0 - fraction.x, fraction.x, x == 1)
                * select(1.0 - fraction.y, fraction.y, y == 1);
            if bilinear <= 0.0 { continue; }
            let previous_surface = textureLoad(previous_geometry, q, 0);
            if previous_surface.w == 0u || previous_surface.z != mask { continue; }
            let prev_depth = bitcast<f32>(previous_surface.x);
            let delta = abs(prev_depth - expected_depth);
            if !(prev_depth > 0.0 && delta <= tolerance) { continue; }
            let agreement = dot(normal, oct_decode(unpack2x16unorm(previous_surface.y)));
            if !(agreement >= SH_HISTORY_NORMAL_MIN) { continue; }
            let tap = load_history(q);
            if !gi_sh_valid(tap) { continue; }
            // Softly prefer the depth/normal-matched tap within the accepted
            // surface, without destroying bilinear continuity on flat areas.
            let depth_weight = 1.0 - 0.5 * clamp(delta / tolerance, 0.0, 1.0);
            let normal_weight = 0.5 + 0.5 * clamp(
                (agreement - SH_HISTORY_NORMAL_MIN) / (1.0 - SH_HISTORY_NORMAL_MIN),
                0.0, 1.0);
            let weight = bilinear * depth_weight * normal_weight;
            history_l00_sum += tap.l00 * weight;
            history_y_sum += tap.l1_y * weight;
            history_z_sum += tap.l1_z * weight;
            history_x_sum += tap.l1_x * weight;
            history_weight += weight;
        }
    }
    if history_weight <= 1e-6 { return fresh; }
    let inv_weight = 1.0 / history_weight;
    let previous = GiShMrt(
        history_l00_sum * inv_weight,
        history_y_sum * inv_weight,
        history_z_sum * inv_weight,
        history_x_sum * inv_weight,
    );
    if !gi_sh_valid(previous) { return fresh; }
    let energy_scale = history_energy_scale(p, dims, full, depth, normal, mask, current, previous);
    // Adapt the effective history length to motion and radiance changes.
    // Small camera motion still accumulates; rapid motion forgets faster.
    let speed = length(motion_uv * vec2f(dims));
    // Per-pixel geometry rejection already guards disocclusions; retain more
    // validated history during forward/backward camera motion to avoid
    // collapsing a quarter-resolution 1-ray estimate to just a few samples.
    let motion_cap = max(fresh_count + 1.0, SH_HISTORY_MAX / (1.0 + 0.12 * speed));
    // Repeated fractional resampling diffuses history. Bound its lifetime
    // by the fractional footprint (zero for exact lattice translations).
    let fractional = 4.0 * fraction * (1.0 - fraction);
    let resample_cap = max(fresh_count + 1.0,
        SH_HISTORY_MAX / (1.0 + 1.5 * max(fractional.x, fractional.y)));
    let retained = min(previous.l00.a, min(motion_cap, resample_cap) - fresh_count) * energy_scale;
    let count = min(SH_HISTORY_MAX, fresh_count + retained);
    let weight = fresh_count / count;
    var history = gi_sh_unpack(previous);
    for (var i = 0u; i < 4u; i++) { history.coeff[i] *= energy_scale; }
    let accumulated = sh_l1_lerp(history, gi_sh_unpack(current), weight);
    let confidence = clamp(count / 8.0, 0.0, 1.0);
    geometry.w = 2u;
    return temporal_pack(gi_sh_pack(accumulated, count, confidence), geometry);
}
