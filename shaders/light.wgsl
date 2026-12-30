// Deferred-освещение: фуллскрин-пасс, аддитивно копит свет в LightBuffer
// (где уже лежит emissive из GBuffer-пасса — приём Flax).
// Сам шейдинг (солнце/shadow_vis, кластерные точечные + тени, APV/hemi
// ambient, просвет SG-T2) — в shaders/shading.wgsl; здесь только декод
// GBuffer и debug-режимы (light_complexity 26, теневые виды misc.w).

#import "common.wgsl"
#import "probes.wgsl"
#import "contact_lighting.wgsl"

// CLUSTER_STRIDE (17) — из shading.wgsl (общий с кластерным циклом точечных).

@group(1) @binding(0) var g_albedo_ao: texture_2d<f32>;
@group(1) @binding(1) var g_normal_rough: texture_2d<f32>;
@group(1) @binding(2) var g_metal: texture_2d<f32>;
@group(1) @binding(3) var g_depth: texture_depth_2d;
@group(1) @binding(4) var shadow_atlas: texture_depth_2d;
@group(1) @binding(16) var g_sss_profile: texture_2d<u32>;

@fragment
fn fs_deferred_light(in: VsOut) -> @location(0) vec4f {
    let dims = textureDimensions(g_depth);
    let pix = vec2i(in.uv * vec2f(dims));
    let depth = textureLoad(g_depth, pix, 0);
    if (depth >= 1.0) {
        return vec4f(0.0); // небо заполнит стадия sky (в light_complexity
                           // её гейтит — небо красит композит по глубине)
    }

    let world = world_pos(in.uv, depth);

    let g0 = textureSampleLevel(g_albedo_ao, linear_sampler, in.uv, 0);
    let g1 = textureSampleLevel(g_normal_rough, linear_sampler, in.uv, 0);
    let g2 = textureSampleLevel(g_metal, linear_sampler, in.uv, 0);

    //%FORWARD_PRELIT_SKIP%

    let albedo = g0.rgb;
    // AO приходит из SSAO-пасса (фаза 2а); g0.a зарезервирован под запечённый AO.
    let ao = combine_ao(textureSampleLevel(ssao_tex, linear_sampler, in.uv, 0).r, in.uv);
    let n = g1_normal_world(g1);
    let rough = g1_rough(g0, g1);
    let metal = g2.r;
    let f0 = mix(vec3f(0.04), albedo, metal);
    // Просвечивание (SG-T2): маска SSS из gbuffer2.a (forward-пасс берёт её
    // из записи инстанса — params2.x).
    let profile = textureLoad(g_sss_profile, pix, 0);
    let trans = sss_profile_transmission(g2.a, profile);

    let v = normalize(frame.camera_pos.xyz - world);
    let view_dist = -(frame.view * vec4f(world, 1.0)).z;

    // light_complexity (этап 34b, mode 26): число источников с вкладом в
    // пиксель — солнце при n·l>0 и точечные кластера в радиусе при n·l>0 и
    // попадании в спот-конус (spot_factor — тот же ворот, что в shading.wgsl:
    // вне конуса вклад ровно 0). Шкала /8: 8 огней — край рампы. Композит
    // раскладывает счёт по false-color рампе (как overdraw 32/33); небо он
    // красит отдельным тоном по глубине — стадия sky в режиме gated, ранний
    // выход выше оставляет в LightBuffer для неба 0.
    if (i32(frame.params.y + 0.5) == 26) {
        var count = 0.0;
        if (frame.sun_dir.w > 0.0 && dot(n, normalize(frame.sun_dir.xyz)) > 0.0) {
            count += 1.0;
        }
        let dist_frag = linear_depth(depth);
        let nd = clamp((dist_frag - frame.misc.x) / (frame.misc.y - frame.misc.x), 0.0, 0.9999);
        let slice = i32(nd * 16.0);
        let cx = min(i32(in.uv.x * 16.0), 15);
        let cy = min(i32(in.uv.y * 16.0), 15);
        let cluster = u32((slice * 16 + cy) * 16 + cx) * CLUSTER_STRIDE;
        let n_lights = light_clusters[cluster];
        for (var j = 0u; j < n_lights; j++) {
            let pl = point_lights[light_clusters[cluster + 1u + j]];
            let to_light = pl.pos_radius.xyz - world;
            let dist = length(to_light);
            let l_dir = to_light / max(dist, 1e-5);
            if (dist < pl.pos_radius.w && dot(n, l_dir) > 0.0 && spot_factor(pl, l_dir) > 0.0) {
                count += 1.0;
            }
        }
        return vec4f(vec3f(count / 8.0), 1.0);
    }

    var result = sss_profile_diffuse(profile);

    // Кастомное освещение (SG12): shading model из gbuffer2.b, код ×0.5
    // (RGBA8 unorm). 1+ — граф сам посчитал прямой свет в emissive:
    // пропускаем солнце/точечные/ambient, оставляя движку GI/туман/SSR.
    let shading_model = g2.b * 2.0;
    if (shading_model < 0.25) {
        // Солнце + CSM-тени + просвет (шейдинг — shading.wgsl).
        if (frame.sun_dir.w > 0.0) {
            let l = normalize(frame.sun_dir.xyz);
            // Диагностика (misc.w): 1 — видимость, 2 — каскадный z, 3 — uv/каскад.
            // Дебаг-выходы остаются сырым полем марча — идут мимо sun_lighting.
            let dbg = frame.misc.w;
            if (dbg > 0.5) {
                let shadow = shadow_vis_factor(in.uv);
                let shadow_debug_pos = shadow_debug_pos(world, view_dist);
                if (dbg < 1.5) {
                    return vec4f(vec3f(shadow), 1.0);
                }
                if (dbg < 2.5) {
                    return vec4f(vec3f(clamp(shadow_debug_pos.z, 0.0, 1.0)), 1.0);
                }
                return vec4f(shadow_debug_pos.xy, shadow_debug_pos.w * 0.25, 1.0);
            }
            result += sun_lighting(n, l, v, f0, rough, albedo, metal, trans, world, view_dist, in.uv)
                * sss_profile_relief_visibility(profile);
        }

        // Точечные света через кластеры (тени атласа граней + просвет).
        result += clustered_contact_points(in.uv, linear_depth(depth), world, n, v, f0, rough, albedo, metal, trans);

        // Ambient: APV-пробы при покрытии объёмом, иначе hemi; плюс
        // спекулярный IBL окружения (shading.wgsl).
        result += deferred_ambient_lighting(world, n, v, albedo, metal, rough, f0, ao);
    }

    return vec4f(result, 1.0);
}
