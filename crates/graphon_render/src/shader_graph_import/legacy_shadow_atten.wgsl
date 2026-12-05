// Теневой атлас солнца (Shadow Attenuation): raw CSM-видимость текущего
// кадра. Алгоритм повторяет shadow_march до temporal accumulation:
// normal-offset, blocker verdict, soft disk, blend каскадов и fade дальности.
@group(1) @binding(6) var sg_shadow_atlas: texture_depth_2d;
@group(1) @binding(7) var sg_shadow_sampler: sampler;

const SG_SHADOW_TAPS: u32 = 12u;
const SG_SHADOW_GOLDEN: f32 = 2.399963;
const SG_SHADOW_BLEND: f32 = 0.15;
const SG_SHADOW_FADE_BAND: f32 = 0.15;

fn sg_shadow_atlas_bilinear(uv_tile: vec2f, tile: f32) -> f32 {
    let dims = vec2f(tile * 2.0);
    let p = uv_tile * dims - vec2f(0.5);
    let base = floor(p);
    let f = p - base;
    let lo = vec2i(0);
    let hi = vec2i(dims) - vec2i(1);
    let c = clamp(vec2i(base), lo, hi);
    let d00 = textureLoad(sg_shadow_atlas, c, 0);
    let d10 = textureLoad(sg_shadow_atlas, clamp(c + vec2i(1, 0), lo, hi), 0);
    let d01 = textureLoad(sg_shadow_atlas, clamp(c + vec2i(0, 1), lo, hi), 0);
    let d11 = textureLoad(sg_shadow_atlas, clamp(c + vec2i(1, 1), lo, hi), 0);
    return mix(mix(d00, d10, f.x), mix(d01, d11, f.x), f.y);
}

fn sg_shadow_cascade(world: vec3f, normal: vec3f, k: u32, seed: f32) -> f32 {
    let vp = frame.csm[k];
    let tile = frame.shadow_extra.w;
    let radius = frame.csm_radii[k];
    let texel_world = 2.0 * radius / tile;

    var n = normal;
    let n_len = length(n);
    if (n_len > 1e-5) {
        n = n / n_len;
    } else {
        n = vec3f(0.0);
    }

    let sun_l = normalize(frame.sun_dir.xyz);
    let offset_n = select(sun_l, n, dot(n, sun_l) > 0.0);
    let shifted = world + offset_n * texel_world * frame.shadow_extra.x;
    let c = vp * vec4f(shifted, 1.0);
    let z_r = c.z;
    let uv_tile =
        vec2f(c.x * 0.5 + 0.5, 0.5 - c.y * 0.5) * 0.5 + cascade_tile(k);

    let half_tex = 0.5 / (tile * 2.0);
    let tile_lo = cascade_tile(k) + vec2f(half_tex);
    let tile_hi = cascade_tile(k) + vec2f(0.5 - half_tex);
    let uv_c = clamp(uv_tile, tile_lo, tile_hi);
    let depth_scale = 1.0 / abs(vp[2][2]);

    let d_lin = sg_shadow_atlas_bilinear(uv_c, tile);
    let atlas_px = vec2i(uv_c * vec2f(tile * 2.0));
    let d_pnt = textureLoad(sg_shadow_atlas, atlas_px, 0);

    let gap_pnt = (d_pnt - z_r) * depth_scale;
    if (gap_pnt < -0.5 * texel_world) {
        return 0.0;
    }
    let gap = (d_lin - z_r) * depth_scale;
    if (d_lin >= 0.9999) {
        return 1.0;
    }
    if (gap <= 0.0) {
        return 0.0;
    }
    if (frame.shadow_extra.z < 0.5) {
        return 1.0;
    }

    let soft = frame.shadow_params.z;
    let r_uv = min(gap * soft / (2.0 * radius), 0.05);
    if (r_uv < 0.3 / tile) {
        return 1.0;
    }

    let nl = clamp(dot(n, sun_l), 0.2, 1.0);
    let tan_slope = sqrt(1.0 - nl * nl) / nl;
    let ang0 = seed * 6.2831853;
    var occluded = 0.0;
    for (var i = 0u; i < SG_SHADOW_TAPS; i++) {
        let fi = f32(i) + 0.5;
        let ang = ang0 + fi * SG_SHADOW_GOLDEN;
        let rr = sqrt((fi + seed * 0.5) / f32(SG_SHADOW_TAPS)) * r_uv;
        let offset = vec2f(cos(ang), sin(ang)) * rr * 0.5;
        let d_tap =
            sg_shadow_atlas_bilinear(clamp(uv_tile + offset, tile_lo, tile_hi), tile);
        let world_step = length(offset) * 2.0 * radius;
        let bias_tap = world_step * tan_slope + texel_world * frame.shadow_extra.y;
        if ((z_r - d_tap) * depth_scale > bias_tap) {
            occluded += 1.0;
        }
    }
    return 1.0 - occluded / f32(SG_SHADOW_TAPS);
}

fn sg_custom_shadow(world: vec3f, normal: vec3f) -> f32 {
    let strength = clamp(frame.shadows.x, 0.0, 1.0);
    if (strength <= 0.0001) {
        return 1.0;
    }

    let view_dist = -(frame.view * vec4f(world, 1.0)).z;
    let k = cascade_index(view_dist);
    if (view_dist > cascade_split_far(k) || view_dist < cascade_split_near(k)) {
        return 1.0;
    }

    // В отличие от shadow_taa здесь нет temporal accumulation: фиксируем
    // world-space seed, чтобы custom lighting не мерцал между кадрами.
    let seed = hash12(vec2f(
        dot(world, vec3f(0.9873, 0.1618, 0.5492)),
        dot(world, vec3f(0.3998, 0.8341, 0.2743)),
    ));

    var vis = sg_shadow_cascade(world, normal, k, seed);
    if (k + 1u < u32(frame.shadow_params.x)) {
        let far_k = cascade_split_far(k);
        let band = SG_SHADOW_BLEND * (far_k - cascade_split_near(k));
        if (band > 0.0 && view_dist > far_k - band) {
            let t = smoothstep(0.0, 1.0, (view_dist - (far_k - band)) / band);
            vis = mix(vis, sg_shadow_cascade(world, normal, k + 1u, seed), t);
        }
    }

    let max_d = frame.shadow_params.y;
    if (max_d > 0.0 && max_d < frame.misc.y) {
        let fade =
            1.0 - smoothstep(max_d * (1.0 - SG_SHADOW_FADE_BAND), max_d, view_dist);
        vis = mix(1.0, vis, fade);
    }
    return mix(1.0, clamp(vis, 0.0, 1.0), strength);
}
