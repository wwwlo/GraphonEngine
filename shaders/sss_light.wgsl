// Deferred light split for screen-space SSS. Keep the existing light.wgsl
// entry for debug views, free lighting graphs and frames without SSS.
#import "contact_lighting.wgsl"

@group(1) @binding(0) var g_albedo_ao: texture_2d<f32>;
@group(1) @binding(1) var g_normal_rough: texture_2d<f32>;
@group(1) @binding(2) var g_metal: texture_2d<f32>;
@group(1) @binding(3) var g_depth: texture_depth_2d;
@group(1) @binding(16) var g_sss_profile: texture_2d<u32>;

struct SssLightOut {
    @location(0) local_light: vec4f,
    @location(1) diffuse: vec4f,
}

// The exact diffuse term from shade() (GGX Schlick + Lambert).
fn sss_direct_diffuse(n: vec3f, l: vec3f, v: vec3f, f0: vec3f, albedo: vec3f, metal: f32) -> vec3f {
    let nl = max(dot(n, l), 0.0);
    if (nl <= 0.0) { return vec3f(0.0); }
    let h = normalize(l + v);
    let f = fresnel_schlick(max(dot(v, h), 0.0), f0);
    return (vec3f(1.0) - f) * (1.0 - metal) * albedo * (nl / 3.14159265);
}

@fragment
fn fs_sss_light(in: VsOut) -> SssLightOut {
    var out: SssLightOut;
    out.local_light = vec4f(0.0);
    out.diffuse = vec4f(0.0);
    let dims = textureDimensions(g_depth);
    let pix = vec2i(in.pos.xy);
    let depth = textureLoad(g_depth, pix, 0);
    if (depth >= 1.0) { return out; }

    let g0 = textureLoad(g_albedo_ao, pix, 0);
    let g1 = textureLoad(g_normal_rough, pix, 0);
    let g2 = textureLoad(g_metal, pix, 0);
    let packed_profile = textureLoad(g_sss_profile, pix, 0);
    let profile = unpack_sss_profile(packed_profile, g2.a);
    // Custom Lighting has a separate linear HDR diffuse output. Emissive
    // and specular remain in the original local light buffer.
    if (g2.b * 2.0 >= 0.25) {
        out.local_light = vec4f(profile.custom_diffuse * (1.0 - profile.weight), 1.0);
        out.diffuse = vec4f(profile.custom_diffuse, profile.weight);
        return out;
    }

    let world = world_pos(in.uv, depth);
    let n = g1_normal_world(g1);
    let v = normalize(frame.camera_pos.xyz - world);
    let view_dist = linear_depth(depth);
    let albedo = g0.rgb;
    let metal = g2.r;
    let rough = g1_rough(g0, g1);
    let f0 = mix(vec3f(0.04), albedo, metal);
    let trans = sss_transmission(g2.a, profile);
    let weight = profile.weight * (1.0 - metal);
    let relief_visibility = sss_profile_relief_visibility(packed_profile);
    let ao = combine_ao(textureSampleLevel(ssao_tex, linear_sampler, in.uv, 0.0).r, in.uv);

    // Non-SSS pixels use exactly the existing lighting implementation.
    if (weight <= 0.0) {
        var local = vec3f(0.0);
        if (frame.sun_dir.w > 0.0) {
            local += sun_lighting(n, normalize(frame.sun_dir.xyz), v, f0, rough, albedo, metal, trans, world, view_dist, in.uv)
                * relief_visibility;
        }
        local += clustered_contact_points(in.uv, view_dist, world, n, v, f0, rough, albedo, metal, trans);
        local += deferred_ambient_lighting(world, n, v, albedo, metal, rough, f0, ao);
        out.local_light = vec4f(local, 1.0);
        return out;
    }

    var diffuse = vec3f(0.0);
    var local = vec3f(0.0);
    if (frame.sun_dir.w > 0.0) {
        let l = normalize(frame.sun_dir.xyz);
        var visibility = shadow_vis_factor(in.uv);
        if (frame.debug_extra.z > 0.5) {
            visibility = mirror_sun_shadow(n, world, view_dist);
        }
        let radiance = frame.sun_color.rgb * frame.sun_dir.w * mix(1.0, visibility, frame.shadows.x)
            * relief_visibility;
        let d = sss_direct_diffuse(n, l, v, f0, albedo, metal);
        diffuse += d * radiance;
        local += max(shade(n, l, v, f0, rough, albedo, metal) - d, vec3f(0.0)) * radiance;
        // Legacy thin-surface transmission stays separate from diffusion.
        let back = pow(saturate(dot(v, -l)), 2.0) * (1.0 - saturate(dot(n, l)));
        local += albedo * trans * back * radiance * SSS_GAIN;
    }

    let nd = clamp((view_dist - frame.misc.x) / (frame.misc.y - frame.misc.x), 0.0, 0.9999);
    let slice = i32(nd * 16.0);
    let cx = min(i32(in.uv.x * 16.0), 15);
    let cy = min(i32(in.uv.y * 16.0), 15);
    let cluster = u32((slice * 16 + cy) * 16 + cx) * CLUSTER_STRIDE;
    let contact_entries = load_contact_local(in.uv);
    for (var j = 0u; j < light_clusters[cluster]; j++) {
        let id = light_clusters[cluster + 1u + j];
        let pl = point_lights[id];
        let to_light = pl.pos_radius.xyz - world;
        let dist = length(to_light);
        let radius = pl.pos_radius.w;
        if (dist < radius && dist > 1e-5) {
            let l = to_light / dist;
            let shadow = min(local_atlas_visibility(in.uv, world, n, pl), contact_local_visibility(contact_entries, id));
            let radiance = pl.color.rgb * point_light_falloff(dist, radius) * spot_factor(pl, l) * shadow;
            let d = sss_direct_diffuse(n, l, v, f0, albedo, metal);
            diffuse += d * radiance;
            local += max(shade(n, l, v, f0, rough, albedo, metal) - d, vec3f(0.0)) * radiance;
            let back = pow(saturate(dot(v, -l)), 2.0) * (1.0 - saturate(dot(n, l)));
            local += albedo * trans * back * radiance * SSS_GAIN;
        }
    }

    // Diffuse ambient follows the exact same APV / hemi selection as shading.
    if (frame.gi_accum.z < 0.5 && frame.output.w < 0.5) {
        if (probe_has_volume() && probe_contains(world)) {
            diffuse += probe_irradiance(world, n) * indirect_diffuse_reflectance(albedo, metal) * ao;
        } else {
            diffuse += mix(frame.ambient_ground.rgb, frame.ambient_sky.rgb, n.y * 0.5 + 0.5) * indirect_diffuse_reflectance(albedo, metal) * ao;
        }
    }
    local += env_specular(n, v, rough, f0, ao);

    // Partition, not an additive brightening: the filtered fraction is
    // removed from the local output and restored by the final Y pass.
    out.local_light = vec4f(local + diffuse * (1.0 - weight), 1.0);
    out.diffuse = vec4f(diffuse, weight);
    return out;
}
