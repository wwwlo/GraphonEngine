// Late surface-only shader graph resources. Earlier variants use zero stubs.
#import "gi_sh_gather.wgsl"
@group(3) @binding(3) var filtered_l00: texture_2d<f32>;
@group(3) @binding(4) var filtered_y: texture_2d<f32>;
@group(3) @binding(5) var filtered_z: texture_2d<f32>;
@group(3) @binding(6) var filtered_x: texture_2d<f32>;
@group(3) @binding(7) var filtered_geometry: texture_2d<u32>;
@group(3) @binding(8) var sg_gi_mask: texture_2d<u32>;
@group(3) @binding(9) var sg_gi_normal: texture_2d<f32>;

struct SgGiSample {
    gathered: GiShGather,
    normal: vec3f,
}

fn sg_directional_gather(uv: vec2f) -> SgGiSample {
    var empty: SgGiSample;
    // The disabled layout binds harmless existing views, never samples them.
    if frame.output.w < 0.5 || !(all(uv >= vec2f(0.0)) && all(uv < vec2f(1.0))) {
        return empty;
    }
    let dims = vec2i(textureDimensions(sg_screen_depth));
    let p = clamp(vec2i(uv * vec2f(dims)), vec2i(0), dims - 1);
    let depth = textureLoad(sg_screen_depth, p, 0);
    if !(depth >= 0.0 && depth < 1.0) { return empty; }
    let n = g1_normal_world(textureLoad(sg_gi_normal, p, 0));
    if !(all(abs(n) <= vec3f(1.01)) && dot(n,n) > 0.5) { return empty; }
    let mask = textureLoad(sg_gi_mask, p, 0).x;
    if (mask & MASK_BIT_FORWARD) != 0u { return empty; }
    return SgGiSample(gi_sh_gather(uv, linear_depth(depth), n, mask, false), n);
}

// Output is E (not E/pi), no material or AO. Zero input normal is the
// sentinel for the final post-decal GBuffer normal. The guide normal stays
// fixed even when the graph asks to evaluate a different lighting normal.
fn sg_sample_directional_gi(uv: vec2f, normal: vec3f) -> vec3f {
    let sample = sg_directional_gather(uv);
    if !sample.gathered.valid || !all(abs(normal) < vec3f(1e10)) { return vec3f(0.0); }
    let n2 = dot(normal, normal);
    var n = sample.normal;
    if n2 > 1e-8 { n = normal * inverseSqrt(n2); }
    return max(sh_l1_evaluate(sample.gathered.sh, n), vec3f(0.0));
}

const SG_GI_LUMA: vec3f = vec3f(0.2126, 0.7152, 0.0722);
fn sg_gi_moment(sh: ShL1Irradiance) -> vec3f {
    return vec3f(dot(sh.coeff[3], SG_GI_LUMA), dot(sh.coeff[1], SG_GI_LUMA),
        dot(sh.coeff[2], SG_GI_LUMA));
}

fn sg_gi_dominant_direction(uv: vec2f) -> vec3f {
    let sample = sg_directional_gather(uv);
    let moment = sg_gi_moment(sample.gathered.sh);
    let len = length(moment);
    if !sample.gathered.valid || !(len > 1e-6) { return vec3f(0.0); }
    return moment / len;
}

fn sg_gi_directionality(uv: vec2f) -> f32 {
    let sample = sg_directional_gather(uv);
    let l00 = dot(sample.gathered.sh.coeff[0], SG_GI_LUMA);
    if !sample.gathered.valid || !(l00 > 1e-6) { return 0.0; }
    // Cosine-convolved L1/L0 ratio for a single incident direction is
    // (2/3)*Y1/Y00 = 2/sqrt(3). Isotropic fields have zero first moment.
    return clamp(length(sg_gi_moment(sample.gathered.sh)) / (1.1547005 * l00), 0.0, 1.0);
}

fn sg_gi_confidence(uv: vec2f) -> f32 {
    return sg_directional_gather(uv).gathered.confidence;
}
