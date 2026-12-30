// Partition outgoing linear radiance into local (unfiltered) and diffusible light.
#import "contact_lighting.wgsl"

struct SssLightParts {
    local: vec3f,
    diffuse: vec3f,
    weight: f32,
}

// The exact diffuse term from shade() (GGX Schlick + Lambert).
fn sss_direct_diffuse(n: vec3f, l: vec3f, v: vec3f, f0: vec3f, albedo: vec3f, metal: f32) -> vec3f {
    let nl = max(dot(n, l), 0.0);
    if (nl <= 0.0) { return vec3f(0.0); }
    let h = normalize(l + v);
    let f = fresnel_schlick(max(dot(v, h), 0.0), f0);
    return (vec3f(1.0) - f) * (1.0 - metal) * albedo * (nl / 3.14159265);
}

fn sss_weighted_light(world: vec3f, n: vec3f, v: vec3f, view_dist: f32, screen_uv: vec2f,
    albedo: vec3f, metal: f32, rough: f32, f0: vec3f, ao: f32, trans: f32,
    weight: f32, relief_visibility: f32) -> SssLightParts {
    var diffuse = vec3f(0.0);
    var local = vec3f(0.0);
    if (frame.sun_dir.w > 0.0) {
        let l = normalize(frame.sun_dir.xyz);
        var visibility = shadow_vis_factor(screen_uv);
        if (frame.debug_extra.z > 0.5) {
            visibility = mirror_sun_shadow(n, world, view_dist);
        }
        let radiance = frame.sun_color.rgb * frame.sun_dir.w * mix(1.0, visibility, frame.shadows.x)
            * cloud_sun(world) * relief_visibility;
        let d = sss_direct_diffuse(n, l, v, f0, albedo, metal);
        diffuse += d * radiance;
        local += max(shade(n, l, v, f0, rough, albedo, metal) - d, vec3f(0.0)) * radiance;
        // Legacy thin-surface transmission stays separate from diffusion.
        let back = pow(saturate(dot(v, -l)), 2.0) * (1.0 - saturate(dot(n, l)));
        local += albedo * trans * back * radiance * SSS_GAIN;
    }

    let nd = clamp((view_dist - frame.misc.x) / (frame.misc.y - frame.misc.x), 0.0, 0.9999);
    let slice = i32(nd * 16.0);
    let cx = min(i32(screen_uv.x * 16.0), 15);
    let cy = min(i32(screen_uv.y * 16.0), 15);
    let cluster = u32((slice * 16 + cy) * 16 + cx) * CLUSTER_STRIDE;
    let contact_entries = load_contact_local(screen_uv);
    for (var j = 0u; j < light_clusters[cluster]; j++) {
        let id = light_clusters[cluster + 1u + j];
        let pl = point_lights[id];
        let to_light = pl.pos_radius.xyz - world;
        let dist = length(to_light);
        let radius = pl.pos_radius.w;
        if (dist < radius && dist > 1e-5) {
            let l = to_light / dist;
            let shadow = min(local_atlas_visibility(screen_uv, world, n, pl), contact_local_visibility(contact_entries, id));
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
    return SssLightParts(local + diffuse * (1.0 - weight), diffuse, weight);
}
