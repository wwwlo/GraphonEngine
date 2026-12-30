// Deferred light split for screen-space SSS. Keep the existing light.wgsl
// entry for debug views, free lighting graphs and frames without SSS.
#import "sss_surface_lighting.wgsl"

@group(1) @binding(0) var g_albedo_ao: texture_2d<f32>;
@group(1) @binding(1) var g_normal_rough: texture_2d<f32>;
@group(1) @binding(2) var g_metal: texture_2d<f32>;
@group(1) @binding(3) var g_depth: texture_depth_2d;
@group(1) @binding(16) var g_sss_profile: texture_2d<u32>;

struct SssLightOut {
    @location(0) local_light: vec4f,
    @location(1) diffuse: vec4f,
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

    let parts = sss_weighted_light(world, n, v, view_dist, in.uv, albedo, metal, rough, f0,
        ao, trans, weight, relief_visibility);
    out.local_light = vec4f(parts.local, 1.0);
    out.diffuse = vec4f(parts.diffuse, parts.weight);
    return out;
}
