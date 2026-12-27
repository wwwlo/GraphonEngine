// Cloud shadow map bake along sun rays (cloud_shadow stage). R = transmittance.
// 2D layer uses stage-3 cloud_field_2d transmittance; Volumetric uses cloud_density().

#import "cloud_density.wgsl"
#import "cloud_shadow_lib.wgsl"

struct CloudShadowParams {
    shape0: vec4f,   // coverage, density, base_m, thickness_m
    shape1: vec4f,   // scale_m, seed, wind_advect_x_m, wind_advect_z_m
    geo: vec4f,      // sea_level_m, mode_kind (0 off, 1 static, 2 dyn2d, 3 volumetric), unused, unused
    grid: vec4f,     // light-space centre xyz in co-moving shadow space
    sun: vec4f,      // sun_dir xyz, unused
};

@group(0) @binding(0) var<uniform> sp: CloudShadowParams;
@group(0) @binding(1) var shape_tex: texture_3d<f32>;
@group(0) @binding(2) var cov_tex: texture_2d<f32>;
@group(0) @binding(3) var repeat_s: sampler;
@group(0) @binding(4) var dst_shadow: texture_storage_2d<rgba16float, write>;

// Stage-3 cloud_layer transmittance along the solar ray from world point p_w.
// Mirrors cloud_layer.wgsl density, tau and Beer-Lambert terms (never divides by 0).
fn cs_2d_sun_transmittance(p_w: vec3f, sun: vec3f) -> f32 {
    let c = sp.shape0;
    let scale_m = max(sp.shape1.x, 1.0);
    let h_eff = c.z - (p_w.y - sp.geo.x);
    let sy = max(sun.y, 0.05);
    let uv = (p_w.xz - vec2f(sp.shape1.z, sp.shape1.w) + sun.xz * (h_eff / sy)) / scale_m;
    var density = cloud_field_2d(uv, c.x) * smoothstep(0.0, 100.0, h_eff) * local_cloud_thickness(uv * scale_m, sp.geo.z);
    if sp.geo.y > 1.5 && sp.geo.y < 2.5 {
        let uv2 = uv + sun.xz * (c.w / sy) / scale_m;
        density += 0.6 * cloud_field_2d(uv2 * 1.63 + vec2f(23.0), c.x) * smoothstep(0.0, 100.0, h_eff + c.w) * local_cloud_thickness(uv2 * scale_m, sp.geo.z);
    }
    let tau = density * c.y * c.w / 600.0;
    return mix(1.0, exp(-tau / max(0.35, sun.y)), smoothstep(0.0, 0.15, sun.y));
}

@compute @workgroup_size(8, 8)
fn cs_cloud_shadow(@builtin(global_invocation_id) id: vec3u) {
    let dims = textureDimensions(dst_shadow);
    if any(id.xy >= dims) {
        return;
    }
    let sun_vec = sp.sun.xyz;
    let kind = sp.geo.y;
    if kind < 0.5 || sp.shape0.x <= 0.0 || sp.shape0.y <= 0.0 || sun_vec.y <= 0.05 {
        textureStore(dst_shadow, id.xy, vec4f(1.0));
        return;
    }

    let basis = cloud_shadow_basis(sun_vec, sp.grid.xy);
    let uv = (vec2f(id.xy) + vec2f(0.5)) / vec2f(dims);
    let offset = (uv * 2.0 - vec2f(1.0)) * CLOUD_SHADOW_RADIUS_M;
    // Keep the plane near the camera along the sun axis, including distant world origins.
    let p_plane = basis.center + basis.u * offset.x + basis.v * offset.y
        + basis.sun * sp.grid.z;

    if kind < 2.5 {
        let tr = cs_2d_sun_transmittance(p_plane+basis.sun*((sp.geo.x-p_plane.y)/basis.sun.y), basis.sun);
        textureStore(dst_shadow, id.xy, vec4f(tr, tr, tr, 1.0));
        return;
    }

    let sea = sp.geo.x;
    let base = sp.shape0.z;
    let thick = sp.shape0.w;
    let h_plane = p_plane.y - sea;
    let t_up = clamp((base + thick - h_plane) / max(basis.sun.y, 0.2), 0.0, 200000.0) + 10000.0;
    let origin = p_plane + basis.sun * t_up;
    let march_dir = -basis.sun;
    let iv = cloud_layer_interval(origin, march_dir, sea, base, thick, t_up + 60000.0);
    if iv.y <= iv.x {
        textureStore(dst_shadow, id.xy, vec4f(1.0));
        return;
    }
    let span = iv.y - iv.x;
    let steps = 24;
    let dt = span / f32(steps);
    let shape = CloudShape(sp.shape0, sp.shape1, vec4f(origin.x, origin.y, origin.z, sea));
    var tau_len = 0.0;
    for (var i = 0; i < steps; i++) {
        let t = iv.x + (f32(i) + 0.5) * dt;
        let p = origin + march_dir * t;
        let fraction = local_cloud_thickness(p.xz - shape.motion.zw, sp.geo.z);
        tau_len += cloud_density_column(p, shape, cov_tex, shape_tex, repeat_s, fraction) * dt;
    }
    let tau = tau_len * CLOUD_SIGMA_PER_DENSITY * sp.shape0.y;
    textureStore(dst_shadow, id.xy, vec4f(vec3f(cloud_shadow_curve(tau)), 1.0));
}
