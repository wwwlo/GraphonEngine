// Volumetric cloud raymarch (cloud_trace). Linear HDR before tonemapping.
// Self-contained group(0) compute module (auto layout), workgroup 8x8.
// Outputs: cloud scatter (rgb = in-scatter relative to layer start, a = T)
// and cloud contribution depth (r = metres along the ray from ray_o).

#import "cloud_density.wgsl"
#import "aurora.wgsl"

struct CloudTraceParams {
    shape0: vec4f,      // coverage, density, base_m, thickness_m
    shape1: vec4f,      // scale_m, seed, wind_advect_x_m, wind_advect_z_m OR aurora RGB and drift
    params2: vec4f,     // sea_level_m, max_dist_m, near, far
    camera_pos: vec4f,  // camera xyz, tan_half_fov (or ortho_size)
    aspect_ortho: vec4f,// aspect, ortho flag, emissive layer, unused
    sun_dir: vec4f,     // xyz = to sun, w = intensity
    sun_col: vec4f,     // atmospheric-at-eye sun color rgb, unused w
    jitter: vec4f,      // trace-texel jitter (xy), phase (z), in_step_jitter flag (w)
    dims: vec4u,        // full_w, full_h, trace_w, trace_h
    steps: vec4u,       // view_steps, light_steps, particle_flag, active_flag
    inv_view: mat4x4f,
};

@group(0) @binding(0) var<uniform> cp: CloudTraceParams;
@group(0) @binding(1) var shape_tex: texture_3d<f32>;
@group(0) @binding(2) var cov_tex: texture_2d<f32>;
@group(0) @binding(3) var repeat_s: sampler;
@group(0) @binding(4) var clamp_s: sampler;
@group(0) @binding(5) var optical: texture_2d<f32>;
@group(0) @binding(6) var sky_view: texture_2d<f32>;
@group(0) @binding(7) var g_depth: texture_depth_2d;
@group(0) @binding(8) var particle_depth: texture_depth_2d;
@group(0) @binding(9) var dst_scatter: texture_storage_2d<rgba16float, write>;
@group(0) @binding(10) var dst_depth: texture_storage_2d<r32float, write>;

fn ct_sun_t(h_km: f32, mu: f32) -> vec3f {
    let r = CLOUD_R_M * 0.001;
    let hk = max(h_km, 0.0);
    let m = -sqrt(hk * (2.0 * r + hk)) / (r + hk);
    if mu < m {
        return vec3f(0.0);
    }
    let uv = vec2f(sqrt(max(0.0, (mu - m) / (1.0 - m))), sqrt(hk * 0.01));
    let dim = vec2f(textureDimensions(optical));
    let suv = (0.5 + clamp(uv, vec2f(0.0), vec2f(1.0)) * (dim - 1.0)) / dim;
    return textureSampleLevel(optical, clamp_s, suv, 0.0).rgb;
}

fn ct_sky_dir_uv(d: vec3f) -> vec2f {
    let u = atan2(d.z, d.x) / 6.28318530718 + 0.5;
    let v = acos(clamp(d.y, -1.0, 1.0)) / CLOUD_PI;
    let dim = vec2f(textureDimensions(sky_view));
    let half_row = 0.5 / dim.y;
    return vec2f(u, clamp(v, half_row, 1.0 - half_row));
}

fn ct_ign(p: vec3f) -> f32 {
    return fract(52.9829189 * fract(0.06711056 * p.x + 0.00583715 * p.y + 0.00623 * p.z));
}

fn ct_linear_depth(d: f32) -> f32 {
    let n = cp.params2.z;
    let f = cp.params2.w;
    if cp.aspect_ortho.y > 0.5 {
        return mix(n, f, d);
    }
    return n * f / max(f - d * (f - n), 1e-5);
}

// Mirrors common.wgsl view_pos/world_pos without a group(0) Frame dependency.
fn ct_world_pos(uv: vec2f, depth: f32) -> vec3f {
    let th = cp.camera_pos.w;
    let aspect = cp.aspect_ortho.x;
    let ortho = cp.aspect_ortho.y > 0.5;
    let ray_v = select(vec3f((uv.x * 2.0 - 1.0) * th * aspect, (1.0 - uv.y * 2.0) * th, -1.0), vec3f(0.0, 0.0, -1.0), ortho);
    let orig_v = select(vec3f(0.0), vec3f((uv.x * 2.0 - 1.0) * th * aspect, (1.0 - uv.y * 2.0) * th, 0.0), ortho);
    let vp = orig_v + ray_v * ct_linear_depth(depth);
    return cp.camera_pos.xyz + (cp.inv_view * vec4f(vp, 0.0)).xyz;
}

fn ct_column(p: vec3f, shape: CloudShape) -> f32 {
    return local_cloud_thickness(p.xz - shape.motion.zw, cp.aspect_ortho.w);
}

fn ct_sun_tau(p_m: vec3f, sun_dir: vec3f, shape: CloudShape, light_steps: i32, max_light_m: f32) -> f32 {
    let liv = cloud_layer_interval(p_m, sun_dir, shape.eye.w, shape.params.z, shape.params.w, max_light_m);
    let span = liv.y - liv.x;
    if span <= 0.0 || light_steps <= 0 {
        return 0.0;
    }
    let n = i32(light_steps);
    let dt = span / f32(n);
    var tau_len = 0.0;
    for (var j = 0; j < n; j++) {
        let t = liv.x + (f32(j) + 0.5) * dt;
        let sample_pos = p_m + sun_dir * t;
        tau_len += cloud_density_column(sample_pos, shape, cov_tex, shape_tex, repeat_s, ct_column(sample_pos, shape)) * dt;
    }
    return tau_len * CLOUD_SIGMA_PER_DENSITY * shape.params.y;
}

@compute @workgroup_size(8, 8)
fn cs_cloud_trace(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= cp.dims.zw) {
        return;
    }
    if cp.steps.w == 0u {
        textureStore(dst_scatter, id.xy, vec4f(0.0, 0.0, 0.0, 1.0));
        textureStore(dst_depth, id.xy, vec4f(0.0));
        return;
    }

    let full_dims = vec2f(cp.dims.xy);
    let trace_dims = vec2f(cp.dims.zw);
    let uv_full = clamp((vec2f(id.xy) + cp.jitter.xy) / trace_dims, vec2f(0.0), vec2f(1.0));
    var ray_o = ct_world_pos(uv_full, 0.0);
    var dir = normalize(ct_world_pos(uv_full, 1.0) - ray_o);

    var max_t = cp.params2.y;
    if cp.steps.w==2u {
        let phi=(uv_full.x-0.5)*2.*CLOUD_PI;
        let theta=uv_full.y*CLOUD_PI;
        ray_o=cp.camera_pos.xyz;
        dir=vec3f(cos(phi)*sin(theta),cos(theta),sin(phi)*sin(theta));
    } else {
        let full_pix = clamp(vec2i(uv_full * full_dims), vec2i(0), vec2i(cp.dims.xy) - vec2i(1));
        var depth = textureLoad(g_depth, full_pix, 0);
        if cp.steps.z != 0u {
            depth = min(depth, textureLoad(particle_depth, full_pix, 0));
        }
        if depth < 1.0 {
            let p_surf = ct_world_pos(uv_full, depth);
            max_t = min(max_t, max(0.0, dot(p_surf - ray_o, dir)));
        }
    }
    let sea_level = cp.params2.x;
    let c0 = cp.shape0;
    let s1 = cp.shape1;
    let iv = cloud_layer_interval(ray_o, dir, sea_level, c0.z, c0.w, max_t);
    if iv.y <= iv.x {
        textureStore(dst_scatter, id.xy, vec4f(0.0, 0.0, 0.0, 1.0));
        textureStore(dst_depth, id.xy, vec4f(min(max_t, 8000.0)));
        return;
    }

    let emissive = cp.aspect_ortho.z > 0.5;
    let sun_dir = normalize(cp.sun_dir.xyz);
    let sun_energy = cp.sun_col.rgb * max(cp.sun_dir.w, 0.0);
    let shape = CloudShape(
        c0,
        vec4f(s1.x, s1.y, s1.z, s1.w),
        vec4f(ray_o.x, ray_o.y, ray_o.z, sea_level),
    );
    let h_eye_km = max(0.0, (ray_o.y - sea_level) * 0.001);
    let t_ref = max(ct_sun_t(h_eye_km, sun_dir.y), vec3f(0.05));

    let dir_hor = normalize(vec3f(dir.x, max(dir.y, 0.12), dir.z));
    let sky_up = textureSampleLevel(sky_view, clamp_s, ct_sky_dir_uv(vec3f(0.0, 1.0, 0.0)), 0.0).rgb;
    let sky_hor = textureSampleLevel(sky_view, clamp_s, ct_sky_dir_uv(dir_hor), 0.0).rgb;
    let ambient_rad = (sky_up * 0.58 + sky_hor * 0.42) * 0.9;

    let a = iv.x;
    let b = iv.y;
    let span = b - a;
    let light_steps = i32(max(cp.steps.y, 1u));
    let max_light_m = shape.params.w * 8.0 + shape.motion.x * 0.5;

    let cos_theta = dot(dir, sun_dir);
    let phase1 = mix(cloud_hg(cos_theta, 0.52), cloud_hg(cos_theta, -0.22), 0.22);
    let phase2 = mix(cloud_hg(cos_theta, 0.22), cloud_hg(cos_theta, -0.1), 0.5);
    let isotropic = 1.0 / (4.0 * CLOUD_PI);

    var l_acc = vec3f(0.0);
    var t_cloud = 1.0;
    var depth_weight = 0.0;
    var depth_acc = 0.0;

    let n_view = i32(max(cp.steps.x, 1u));
    // Grazing rays can span tens of kilometres while the first visible
    // scattering is only a few metres away. Preserve short near intervals.
    let bias = smoothstep(2.0, 12.0, span / max(c0.w, 1.0));
    let inv_count = 1.0 / f32(n_view);
    let capture_offset = select(0., cp.jitter.z, emissive && cp.steps.w == 2u);
    let in_step_jitter = select(0.5 + capture_offset, ct_ign(vec3f(vec2f(id.xy), cp.jitter.z)), cp.jitter.w > 0.5);
    // Fade distant, unresolved curtains near the horizon for ground observers.
    let visibility = mix(smoothstep(0.1, 0.44, dir.y), 1., smoothstep(0., c0.z, ray_o.y - sea_level));
    for (var i = 0; i < n_view; i++) {
        if t_cloud <= 0.004 {
            break;
        }
        let u = f32(i) * inv_count;
        let lo = mix(u, u*u, bias);
        let hi = mix(u+inv_count, (u+inv_count)*(u+inv_count), bias);
        let dt = (hi-lo)*span;
        let tm = a + lo*span + in_step_jitter*dt;
        let p = ray_o + dir * tm;
        let h = cloud_altitude_above_sea_m(p, ray_o, sea_level);
        let hn = clamp((h - c0.z) / max(c0.w, 1.0), 0.0, 1.0);
        if emissive {
            // Optically thin emission. No extinction, solar march or cloud noise.
            let profile = smoothstep(0., 0.065, hn) * exp(-3.8 * hn) * (1. - smoothstep(0.7, 1., hn));
            let field = aurora_curtain(p.xz, s1.w, hn);
            let weight = field * profile * (dt / c0.w) * 4. * visibility;
            l_acc += s1.rgb * weight;
            depth_acc += tm * weight;
            depth_weight += weight;
            continue;
        }
        let column = ct_column(p, shape);
        let dens = cloud_density_column(p, shape, cov_tex, shape_tex, repeat_s, column);
        if dens < 1e-4 {
            continue;
        }
        let sigma = dens * c0.y * CLOUD_SIGMA_PER_DENSITY;
        let step_t = exp(-sigma * dt);

        let sun_tau = select(ct_sun_tau(p, sun_dir, shape, light_steps, max_light_m), 50.0, sun_dir.y <= 0.02);
        let t_sun1 = exp(-sun_tau);
        let t_sun2 = exp(-sun_tau * 0.32);
        let sun_trans_at_h = ct_sun_t(max(h, 0.0) * 0.001, sun_dir.y);
        let sun_light = sun_energy * (sun_trans_at_h / t_ref);
        // Both HG lobes already integrate to one over the sphere. Split the
        // incident energy between single scattering and a broader second lobe.
        let ms1 = phase1 * 0.72 * t_sun1;
        let ms2 = (phase2 * 0.18 + isotropic * 0.10) * t_sun2;
        let local_hn = clamp((h - c0.z) / (max(c0.w, 1.) * column), 0., 1.);
        let ambient_term = ambient_rad * mix(0.68, 1.0, local_hn) * exp(-dens * 0.25);
        let source = (sun_light * (ms1 + ms2) + ambient_term) * CLOUD_ALBEDO;

        let dl = t_cloud * source * (1.0 - step_t);
        l_acc += dl;
        let w = dl.x * 0.2126 + dl.y * 0.7152 + dl.z * 0.0722 + (1.0 - step_t) * t_cloud * 1e-4;
        depth_weight += w;
        depth_acc += w * tm;

        t_cloud *= step_t;
    }

    let d_contrib = select(b, depth_acc / max(depth_weight, 1e-12), depth_weight > 1e-8);
    textureStore(dst_scatter, id.xy, vec4f(max(l_acc, vec3f(0.0)), clamp(t_cloud, 0.0, 1.0)));
    textureStore(dst_depth, id.xy, vec4f(d_contrib));
}
