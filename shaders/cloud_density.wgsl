// Volumetric cloud shell geometry and shared density. World metres, Y-up.
// Pure library: no global bindings, textures/samplers passed explicitly.

const CLOUD_R_M = 6360000.0;
const CLOUD_SIGMA_PER_DENSITY = 0.012; // m^-1 extinction per unit density at density=1
const CLOUD_ALBEDO = 0.98;
const CLOUD_PI = 3.14159265359;

struct CloudShape {
    params: vec4f, // coverage, density, base_m, thickness_m
    motion: vec4f, // scale_m, seed, wind_advect_x_m, wind_advect_z_m
    eye: vec4f,    // reference origin xyz (m), sea_level_m (m)
};

// Exact altitude above sea level from (R + h)^2 - R^2 = v rationalized, avoiding
// subtraction of ~4e13 squares in f32 (millimetre precision on km paths).
fn cloud_altitude_above_sea_m(p_m: vec3f, eye_m: vec3f, sea_level_m: f32) -> f32 {
    let r = CLOUD_R_M;
    let h0 = eye_m.y - sea_level_m;
    let d = p_m - eye_m;
    let v = h0 * (2.0 * r + h0) + 2.0 * d.y * (r + h0) + dot(d, d);
    return v / (sqrt(max(r * r, r * r + v)) + r);
}

// Intersection of a ray with the spherical cloud shell in metres, clipped by
// max_dist_m and the ground sphere. Empty result is vec2f(0).
fn cloud_layer_interval(origin_m: vec3f, dir_in: vec3f, sea_level_m: f32, base_m: f32, thick_m: f32, max_dist_m: f32) -> vec2f {
    let dlen = length(dir_in);
    if dlen < 1e-6 || thick_m <= 0.0 || max_dist_m <= 0.0 {
        return vec2f(0.0);
    }
    let dir = dir_in / dlen;
    let r = CLOUD_R_M;
    let h0 = origin_m.y - sea_level_m;
    if h0 < -1.0 {
        return vec2f(0.0);
    }
    let r_origin = r + h0;
    let b = r_origin * dir.y;
    let c_ground = h0 * (2.0 * r + h0);
    var limit = max_dist_m;
    let dg = b * b - c_ground;
    if dg >= 0.0 {
        let tg = -b - sqrt(dg);
        if tg >= 0.0 {
            limit = min(limit, tg);
        }
    }
    let base = max(base_m, 0.0);
    let top = base + thick_m;
    let c_top = (h0 - top) * (2.0 * r + h0 + top);
    let dout = b * b - c_top;
    if dout <= 0.0 {
        return vec2f(0.0);
    }
    let so = sqrt(dout);
    var lo = max(0.0, -b - so);
    var hi = min(-b + so, limit);
    let c_base = (h0 - base) * (2.0 * r + h0 + base);
    let din = b * b - c_base;
    if din >= 0.0 {
        let si = sqrt(din);
        if h0 < base {
            lo = max(lo, -b + si);
        } else if (-b - si) > lo {
            hi = min(hi, -b - si);
        }
    }
    if hi <= lo || !(hi > -1e30 && hi < 1e30) {
        return vec2f(0.0);
    }
    return vec2f(lo, hi);
}

// Dimensionless cloud density in [0, 1]: 2D coverage map + vertical profile +
// periodic 3D shape noise + detail erosion. Pre-generated textures keyed by seed.
fn cloud_density(p_m: vec3f, shape: CloudShape, cov_tex: texture_2d<f32>, shape_tex: texture_3d<f32>, smp: sampler) -> f32 {
    return cloud_density_column(p_m, shape, cov_tex, shape_tex, smp, 1.);
}

// Only the sampled column shrinks; ray/sun intervals keep the full outer shell.
fn cloud_density_column(p_m: vec3f, shape: CloudShape, cov_tex: texture_2d<f32>, shape_tex: texture_3d<f32>, smp: sampler, column: f32) -> f32 {
    let cov = shape.params.x;
    let dens = shape.params.y;
    let base = shape.params.z;
    let q = vec3f(p_m.x - shape.motion.z, p_m.y, p_m.z - shape.motion.w);
    let thick = max(shape.params.w, 1.0) * column;
    if cov <= 0.0 || dens <= 0.0 || thick <= 0.0 {
        return 0.0;
    }
    let h = cloud_altitude_above_sea_m(p_m, shape.eye.xyz, shape.eye.w);
    let hn = (h - base) / thick;
    if hn <= 0.0 || hn >= 1.0 {
        return 0.0;
    }
    let profile = smoothstep(0.0, 0.16, hn) * (1.0 - smoothstep(0.62, 1.0, hn));
    let scale_m = max(shape.motion.x, 1.0);
    let n_cov = textureSampleLevel(cov_tex, smp, q.xz / (scale_m * 4.0), 0.0).r;
    let thr = mix(0.72, 0.18, cov);
    let cmask = smoothstep(thr, thr + 0.14, n_cov);
    if cmask <= 0.001 {
        return 0.0;
    }
    // Distort the coverage cells before erosion. Vertical noise follows
    // shell thickness so thin layers retain a broken, rounded upper surface.
    let local = vec3f(q.x / scale_m, hn * 0.24, q.z / scale_m);
    let warp = textureSampleLevel(shape_tex, smp, local * 0.59, 0.).rgb - 0.5;
    let n3 = textureSampleLevel(shape_tex, smp, local + warp * 0.16, 0.0);
    let form = 0.62 * n3.r + 0.24 * n3.g + 0.14 * n3.b;
    let edge = 0.18 * (1.0 - smoothstep(0.,0.22,hn)) + 0.58 * smoothstep(0.35,1.,hn);
    let body = clamp((form * 0.84 + cmask * 0.54 - 0.54 - edge) / 0.42, 0.0, 1.0) * cmask;
    let detail = textureSampleLevel(shape_tex, smp, local * 2.8 + warp * 0.22 + vec3f(0.31, 0.67, 0.17), 0.0).a;
    let erode_amt = 0.52 * (1.0 - profile * 0.7);
    let eroded = clamp((body - (1.0 - detail) * erode_amt * (1.0 - body * 0.45)) / (1.0 - erode_amt * 0.5), 0.0, 1.0);
    return eroded * profile;
}

fn cloud_hg(cos_theta: f32, g: f32) -> f32 {
    let g2 = g * g;
    return (1.0 - g2) / (4.0 * CLOUD_PI * pow(max(0.001, 1.0 + g2 - 2.0 * g * cos_theta), 1.5));
}

// Stage-3 2D coverage noise (identical hash/octaves to cloud_layer.wgsl).
fn cloud_2d_hash(p: vec2f) -> f32 {
    var q = fract(vec3f(p.xyx) * 0.1031);
    q += dot(q, q.yzx + 33.33);
    return fract((q.x + q.y) * q.z);
}

fn cloud_2d_noise(p: vec2f) -> f32 {
    let i = floor(p);
    let u = smoothstep(vec2f(0.0), vec2f(1.0), fract(p));
    return mix(mix(cloud_2d_hash(i), cloud_2d_hash(i + vec2f(1.0, 0.0)), u.x),
               mix(cloud_2d_hash(i + vec2f(0.0, 1.0)), cloud_2d_hash(i + vec2f(1.0, 1.0)), u.x), u.y);
}

fn cloud_field_2d(p: vec2f, coverage: f32) -> f32 {
    var pos = p;
    var weight = 0.52;
    var n = 0.0;
    for (var i = 0; i < 5; i++) {
        n += cloud_2d_noise(pos) * weight;
        pos = mat2x2f(1.7, 1.22, -1.22, 1.7) * pos + vec2f(11.0, 17.0);
        weight *= 0.5;
    }
    let threshold = 0.96 - coverage * 0.98;
    return smoothstep(threshold, threshold + 0.22, n);
}
