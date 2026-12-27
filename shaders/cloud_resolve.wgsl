// Temporal resolve and depth-aware upsample for volumetric clouds (cloud_resolve).
// Self-contained group(0) compute module, workgroup 8x8. Reference runs with
// temporal_enabled = 0 and trace_dims == full_dims (exact copy, weight 0).

struct CloudResolveParams {
    cam: vec4f,         // camera_pos xyz, tan_half_fov (or ortho_size)
    clip: vec4f,        // near, far, aspect, ortho_flag
    hist_cfg: vec4f,    // history_valid (0/1), base_history_weight, depth_reject_rel, depth_reject_abs_m
    wind_shift: vec4f,  // wind_dx_m, 0, wind_dz_m, temporal_enabled (0/1)
    prev_cam: vec4f,    // prev_camera_pos xyz, unused
    dims: vec4u,        // full_w, full_h, trace_w, trace_h
    prev_view_proj: mat4x4f,
    inv_view: mat4x4f,
};

@group(0) @binding(0) var<uniform> rp: CloudResolveParams;
@group(0) @binding(1) var trace_scatter: texture_2d<f32>;
@group(0) @binding(2) var trace_depth: texture_2d<f32>;
@group(0) @binding(3) var hist_scatter: texture_2d<f32>;
@group(0) @binding(4) var hist_depth: texture_2d<f32>;
@group(0) @binding(5) var linear_s: sampler;
@group(0) @binding(6) var dst_out: texture_storage_2d<rgba16float, write>;
@group(0) @binding(7) var dst_out_aux: texture_storage_2d<rgba16float, write>;
@group(0) @binding(8) var hist_out_scatter: texture_storage_2d<rgba16float, write>;
@group(0) @binding(9) var hist_out_depth: texture_storage_2d<r32float, write>;

@group(0) @binding(10) var scene_depth: texture_depth_2d;
@group(0) @binding(11) var particle_depth: texture_depth_2d;

fn cr_linear_depth(d: f32) -> f32 {
    let n = rp.clip.x;
    let f = rp.clip.y;
    if rp.clip.w > 0.5 {
        return mix(n, f, d);
    }
    return n * f / max(f - d * (f - n), 1e-5);
}

struct CrRay { ro: vec3f, dir: vec3f };

fn cr_ray(uv: vec2f) -> CrRay {
    let th = rp.cam.w;
    let aspect = rp.clip.z;
    let ortho = rp.clip.w > 0.5;
    let ray_v = select(vec3f((uv.x * 2.0 - 1.0) * th * aspect, (1.0 - uv.y * 2.0) * th, -1.0), vec3f(0.0, 0.0, -1.0), ortho);
    let orig_v = select(vec3f(0.0), vec3f((uv.x * 2.0 - 1.0) * th * aspect, (1.0 - uv.y * 2.0) * th, 0.0), ortho);
    let vp0 = orig_v + ray_v * cr_linear_depth(0.0);
    let vp1 = orig_v + ray_v * cr_linear_depth(1.0);
    let ro = rp.cam.xyz + (rp.inv_view * vec4f(vp0, 0.0)).xyz;
    let far_p = rp.cam.xyz + (rp.inv_view * vec4f(vp1, 0.0)).xyz;
    return CrRay(ro, normalize(far_p - ro));
}

@compute @workgroup_size(8, 8)
fn cs_cloud_resolve(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= rp.dims.xy) {
        return;
    }
    let trace_dims = vec2i(rp.dims.zw);
    let trace_max = trace_dims - vec2i(1);
    let full_dims_f = vec2f(rp.dims.xy);
    let trace_dims_f = vec2f(rp.dims.zw);
    let uv = (vec2f(id.xy) + vec2f(0.5)) / full_dims_f;

    let tf = uv * trace_dims_f - vec2f(0.5);
    let i0 = vec2i(floor(tf));
    let frac_xy = fract(tf);
    let tc_center = clamp(vec2i(floor(tf+0.5)), vec2i(0), trace_max);
    let d_ref = textureLoad(trace_depth, tc_center, 0).r;

    var z = textureLoad(scene_depth,id.xy,0);
    if rp.prev_cam.w > 0.5 { z=min(z,textureLoad(particle_depth,id.xy,0)); }
    let slope=(uv*2.-1.)*rp.cam.w*vec2f(rp.clip.z,1.);
    let limit=select((cr_linear_depth(z)-rp.clip.x)*select(length(vec3f(slope,1.)),1.,rp.clip.w>0.5),1e20,z>=1.);
    var acc_l = vec3f(0.0);
    var acc_t = 0.0;
    var has_extinction = false;
    var acc_d = 0.0;
    var wsum = 0.0;
    for (var sy = 0; sy < 2; sy++) {
        for (var sx = 0; sx < 2; sx++) {
            let tpos = clamp(i0 + vec2i(sx, sy), vec2i(0), trace_max);
            let bw_x = select(1.0 - frac_xy.x, frac_xy.x, sx == 1);
            let bw_y = select(1.0 - frac_xy.y, frac_xy.y, sy == 1);
            let s = textureLoad(trace_scatter, tpos, 0);
            let d_k = textureLoad(trace_depth, tpos, 0).r;
            if d_k > limit + 0.5 {continue;}
            let dw = 1.0 / (0.25 + abs(d_k - d_ref) / max(250.0, d_ref * 0.1));
            let w = bw_x * bw_y * dw;
            acc_l += s.rgb * w;
            acc_t += s.a * w;
            has_extinction = has_extinction || (w > 0. && s.a < 1.);
            acc_d += d_k * w;
            wsum += w;
        }
    }
    let cur_l = max(acc_l / max(wsum, 1e-6), vec3f(0.0));
    // A fully transparent footprint is exactly T=1. The weighted ratio can round
    // below one before the RGBA16F store. Do not clamp away any real extinction
    // or emissive radiance; retain the normal weighted filter for nonempty input.
    let cur_t = select(1., clamp(acc_t / max(wsum, 1e-6), 0.0, 1.0), has_extinction && wsum > 1e-6);
    let cur_d = max(acc_d / max(wsum, 1e-6), 0.0);

    var out_l = cur_l;
    var out_t = cur_t;
    var hist_w = 0.0;

    // A purely emissive aurora contributes radiance without reducing transmission.
    let has_signal = cur_t < 0.99999 || any(cur_l > vec3f(1e-6));
    if has_signal && rp.hist_cfg.x > 0.5 && rp.wind_shift.w > 0.5 && rp.clip.w < 0.5 {
        let r = cr_ray(uv);
        let world_pt = r.ro + r.dir * cur_d;
        let p_prev = world_pt - rp.wind_shift.xyz;
        let prev_clip = rp.prev_view_proj * vec4f(p_prev, 1.0);
        if prev_clip.w > 1e-4 {
            let prev_uv = vec2f(
                prev_clip.x / prev_clip.w * 0.5 + 0.5,
                0.5 - prev_clip.y / prev_clip.w * 0.5,
            );
            let in_bounds = all(prev_uv >= vec2f(0.0)) && all(prev_uv <= vec2f(1.0));
            let hpix = clamp(vec2i(prev_uv * full_dims_f), vec2i(0), vec2i(rp.dims.xy) - vec2i(1));
            let d_hist = textureLoad(hist_depth, hpix, 0).r;
            let expected_d = length(p_prev - rp.prev_cam.xyz);
            let tol = max(rp.hist_cfg.w, rp.hist_cfg.z * expected_d);
            let hcol = textureSampleLevel(hist_scatter, linear_s, prev_uv, 0.0);
            let h_finite = all(abs(hcol) < vec4f(1e20)) && d_hist > 0.0 && d_hist < 1e20;
            let depth_ok = abs(d_hist - expected_d) <= tol;
            if in_bounds && h_finite && depth_ok {
                var min_l = vec3f(1e30);
                var max_l = vec3f(0.0);
                var min_t = 1.0;
                var max_t = 0.0;
                for (var dy = -1; dy <= 1; dy++) {
                    for (var dx = -1; dx <= 1; dx++) {
                        let spos = clamp(tc_center + vec2i(dx, dy), vec2i(0), trace_max);
                        let s = textureLoad(trace_scatter, spos, 0);
                        min_l = min(min_l, s.rgb);
                        max_l = max(max_l, s.rgb);
                        min_t = min(min_t, s.a);
                        max_t = max(max_t, s.a);
                    }
                }
                let pad_l = (max_l - min_l) * 0.15 + vec3f(0.02);
                let hl = clamp(hcol.rgb, max(min_l - pad_l, vec3f(0.0)), max_l + pad_l);
                let ht = clamp(hcol.a, max(min_t - 0.05, 0.0), min(max_t + 0.05, 1.0));
                hist_w = clamp(rp.hist_cfg.y, 0.0, 0.98);
                out_l = mix(cur_l, hl, hist_w);
                out_t = mix(cur_t, ht, hist_w);
            }
        }
    }

    let res = vec4f(max(out_l, vec3f(0.0)), clamp(out_t, 0.0, 1.0));
    textureStore(dst_out, id.xy, res);
    textureStore(dst_out_aux, id.xy, vec4f(hist_w, cur_d * 0.001, 0.0, 1.0));
    textureStore(hist_out_scatter, id.xy, res);
    textureStore(hist_out_depth, id.xy, vec4f(cur_d));
}
