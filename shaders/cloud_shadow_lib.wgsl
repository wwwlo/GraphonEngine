// Pure library for cloud shadow map projection and sampling.
// No global bindings: safe to #import from any shader that binds the map itself.

const CLOUD_SHADOW_RADIUS_M = 12000.0; // half-extent of the ortho sun-aligned map
const CLOUD_SHADOW_FEATHER = 0.08;     // fractional border width blended to 1.0

struct CloudShadowBasis {
    u: vec3f,
    v: vec3f,
    sun: vec3f,
    center: vec3f,
};

// Orthonormal basis perpendicular to sun with texel-snapped origin (shimmer-free).
fn cloud_shadow_basis(sun_dir_in: vec3f, camera_pos: vec3f) -> CloudShadowBasis {
    let sun = normalize(sun_dir_in);
    let up_ref = select(vec3f(0.0, 1.0, 0.0), vec3f(1.0, 0.0, 0.0), abs(sun.y) > 0.98);
    let u = normalize(cross(up_ref, sun));
    let v = cross(sun, u);
    let texel = (2.0 * CLOUD_SHADOW_RADIUS_M) / 1024.0;
    let px = round(dot(camera_pos, u) / texel) * texel;
    let py = round(dot(camera_pos, v) / texel) * texel;
    let center = u * px + v * py;
    return CloudShadowBasis(u, v, sun, center);
}

// Returns (uv, edge_feather_weight) in [0,1]^2; projection along sun leaves u/v unchanged.
fn cloud_shadow_project(p_m: vec3f, basis: CloudShadowBasis) -> vec3f {
    let rel = p_m - basis.center;
    let uv = vec2f(dot(rel, basis.u), dot(rel, basis.v)) / (2.0 * CLOUD_SHADOW_RADIUS_M) + vec2f(0.5);
    let edge = min(min(uv.x, 1.0 - uv.x), min(uv.y, 1.0 - uv.y));
    let weight = smoothstep(0.0, CLOUD_SHADOW_FEATHER, edge);
    return vec3f(clamp(uv, vec2f(0.0), vec2f(1.0)), weight);
}

// Manual bilinear via textureLoad: works for non-filterable sample types and needs no sampler.
fn cloud_shadow_bilinear(tex: texture_2d<f32>, uv: vec2f) -> f32 {
    let dim = vec2i(textureDimensions(tex));
    if dim.x <= 1 || dim.y <= 1 {
        return textureLoad(tex, vec2i(0), 0).r;
    }
    let p = clamp(uv * vec2f(dim) - 0.5, vec2f(0.0), vec2f(dim - vec2i(1)));
    let i0 = vec2i(floor(p));
    let f = fract(p);
    let i1 = min(i0 + vec2i(1), dim - vec2i(1));
    let a = textureLoad(tex, i0, 0).r;
    let b = textureLoad(tex, vec2i(i1.x, i0.y), 0).r;
    let c = textureLoad(tex, vec2i(i0.x, i1.y), 0).r;
    let d = textureLoad(tex, i1, 0).r;
    return mix(mix(a, b, f.x), mix(c, d, f.x), f.y);
}

// Soft shadow response to optical depth: empty layer (tau=0) gives exact 1.0,
// dense cloud lowers transmittance, multiple scattering softens the floor.
fn cloud_shadow_curve(tau: f32) -> f32 {
    let t = max(tau, 0.0);
    return 0.85 * exp(-0.85 * t) + 0.15 * exp(-0.25 * t);
}

// World-space cloud shadow transmittance at a surface point (1 = unshadowed).
fn cloud_shadow_sample(tex: texture_2d<f32>, p_m: vec3f, sun_dir: vec3f, camera_pos: vec3f) -> f32 {
    if length(sun_dir) < 1e-5 {
        return 1.0;
    }
    let basis = cloud_shadow_basis(sun_dir, camera_pos);
    let pr = cloud_shadow_project(p_m, basis);
    if pr.z <= 0.0 {
        return 1.0;
    }
    let s = clamp(cloud_shadow_bilinear(tex, pr.xy), 0.0, 1.0);
    return mix(1.0, s, pr.z);
}
