// Deferred-освещение: фуллскрин-пасс, аддитивно копит свет в LightBuffer
// (где уже лежит emissive из GBuffer-пасса — приём Flax).
// Фаза 1: направленный + цикл до 8 точечных; кластеризация — фаза 3,
// с 38b — индексированные списки (счётчик + индексы огней на кластер,
// зеркалят CLUSTER_STRIDE в resources.rs / build_light_clusters в stage.rs).

#import "common.wgsl"
#import "probes.wgsl"

const CLUSTER_STRIDE: u32 = 17u; // 1 + CLUSTER_LIST_CAP (resources.rs)

// Просвечивание листвы/ткани (SG-T2): сила backlight-термина. Маска и цвет
// берутся из gbuffer2.a × albedo (маска = «Пропускание» × «Сила просвета»,
// свёрнута в params2.x на CPU — stage.rs); SSS_GAIN — максимум при маске 1.
// Геометрия — классическая аппроксимация «свет сквозь тонкую пластину»:
// вклад растёт с (-n·l). Теневой фактор ЕСТЬ (решение 2026-10-24: в тени
// просвета нет) — солнце гасит марш к солнцу сквозь чужой окклюдер, точечные
// — отдельный запрос со смещением к свету. Собственная карточка себя не
// перекрывает: точка шейдинга лежит на плоскости её же глубины в атласе.
const SSS_GAIN: f32 = 6.0;

@group(0) @binding(1) var<uniform> point_lights: array<PointLight, 32>;
@group(0) @binding(2) var<storage, read> light_clusters: array<u32>;

@group(1) @binding(0) var g_albedo_ao: texture_2d<f32>;
@group(1) @binding(1) var g_normal_rough: texture_2d<f32>;
@group(1) @binding(2) var g_metal: texture_2d<f32>;
@group(1) @binding(3) var g_depth: texture_depth_2d;
@group(1) @binding(4) var shadow_atlas: texture_depth_2d;
@group(1) @binding(5) var linear_sampler: sampler;
@group(1) @binding(6) var shadow_vis: texture_2d<f32>; // накопленный теневой TAA
@group(1) @binding(7) var ssao_tex: texture_2d<f32>;
@group(1) @binding(8) var point_atlas: texture_depth_2d;   // 38d
@group(1) @binding(9) var point_cmp: sampler_comparison;   // 38d
@group(1) @binding(12) var sao_tex: texture_2d<f32>;       // второй AO (GShade SAO)

// Тени — Tiny Glade (фаза 5b): марч и накопление живут в стадии shadow_taa
// (экранное разрешение); здесь одна билинейная выборка накопленного поля.
// debug_out: xy = uv внутри каскада (v = 0.5 − 0.5·ndc.y — конвенция атласа),
// z = pos.z, w = индекс каскада.
fn sample_shadow(screen_uv: vec2f, world: vec3f, view_dist: f32, debug_out: ptr<function, vec4f>) -> f32 {
    let idx = cascade_index(view_dist);
    let pos = frame.csm[idx] * vec4f(world, 1.0);
    *debug_out = vec4f(pos.x * 0.5 + 0.5, 0.5 - pos.y * 0.5, pos.z, f32(idx));

    return textureSampleLevel(shadow_vis, linear_sampler, screen_uv, 0.0).r;
}

// GGX: D — Trowbridge-Reitz, V — Smith separable, F — Schlick.
fn g1_smith(n_dot_x: f32, a2: f32) -> f32 {
    return 2.0 * n_dot_x / (n_dot_x + sqrt(a2 + (1.0 - a2) * n_dot_x * n_dot_x));
}

fn shade(n: vec3f, l: vec3f, v: vec3f, f0: vec3f, rough: f32, albedo: vec3f, metal: f32) -> vec3f {
    let h = normalize(l + v);
    let n_dot_l = max(dot(n, l), 0.0);
    if (n_dot_l <= 0.0) { return vec3f(0.0); }
    let n_dot_v = max(dot(n, v), 1e-4);
    let n_dot_h = max(dot(n, h), 0.0);
    let v_dot_h = max(dot(v, h), 0.0);

    let a = rough * rough;
    let a2 = a * a;
    let d = a2 / (3.14159265 * pow(n_dot_h * n_dot_h * (a2 - 1.0) + 1.0, 2.0));
    let vis = (g1_smith(n_dot_l, a2) * g1_smith(n_dot_v, a2)) / (4.0 * n_dot_l * n_dot_v);
    let f = fresnel_schlick(v_dot_h, f0);

    let specular = d * vis * f;
    let kd = (vec3f(1.0) - f) * (1.0 - metal);
    let diffuse = kd * albedo / 3.14159265;
    // Sheen (ткань): распределение Charlie + велвет-видимость вместо Smith —
    // энергия на скользящих углах, где GGX почти пуст (SPI SIGGRAPH 2017,
    // игровой разбор Narkowicz «Cloth Shading»). Smith пропущен целиком;
    // знаменатель V > 0 всегда (n_dot_l > 0, n_dot_v ≥ 1e-4), sin_th ∈ [0,1]
    // при rough ≥ 0.045 — NaN нет.
    // shortcut: sheen без ручек (цвет = albedo, сила фиксирована) — свободных
    // слотов в записи инстанса нет; развести при её расширении
    let sin_th = sqrt(max(0.0, 1.0 - n_dot_h * n_dot_h));
    let d_charlie = (2.0 + 1.0 / rough) * pow(sin_th, 0.5 / rough) / 6.2831853;
    let v_charlie = 1.0 / (4.0 * max(n_dot_l + n_dot_v - n_dot_l * n_dot_v, 1e-4));
    let sheen = albedo * d_charlie * v_charlie;
    return (diffuse + specular + sheen) * n_dot_l;
}

@fragment
fn fs_deferred_light(in: VsOut) -> @location(0) vec4f {
    let dims = textureDimensions(g_depth);
    let pix = vec2i(in.uv * vec2f(dims));
    let depth = textureLoad(g_depth, pix, 0);
    if (depth >= 1.0) {
        return vec4f(0.0); // небо заполнит стадия sky
    }

    let world = world_pos(in.uv, depth);

    let g0 = textureSampleLevel(g_albedo_ao, linear_sampler, in.uv, 0);
    let g1 = textureSampleLevel(g_normal_rough, linear_sampler, in.uv, 0);
    let g2 = textureSampleLevel(g_metal, linear_sampler, in.uv, 0);

    let albedo = g0.rgb;
    // AO приходит из SSAO-пасса (фаза 2а); g0.a зарезервирован под запечённый AO.
    var ao = textureSampleLevel(ssao_tex, linear_sampler, in.uv, 0).r;
    // SAO (второй AO, GShade AO_SAO): min вместо умножения — объединение
    // окклюзии без двойного затемнения щелей; выключенный (стейдж скипает
    // пассы, sao_tex не пишется) не трогает AO.
    if (frame.sao.x > 0.5) {
        ao = min(ao, textureSampleLevel(sao_tex, linear_sampler, in.uv, 0).r);
    }
    let n = oct_normal_world(g1.xy);
    let rough = clamp(g1.z, 0.045, 1.0);
    let metal = g2.r;
    let f0 = mix(vec3f(0.04), albedo, metal);
    // Просвечивание (SG-T2): маска SSS из gbuffer2.a — backlight-термин
    // ниже, в ветках солнца и точечных (shade() тут не годится: его ранний
    // return при n·l≤0 убивает свет сзади).
    let trans = g2.a;

    let v = normalize(frame.camera_pos.xyz - world);
    let view_dist = -(frame.view * vec4f(world, 1.0)).z;

    // light_complexity (этап 34b, mode 26): число источников с вкладом в
    // пиксель — солнце при n·l>0 и точечные кластера в радиусе при n·l>0.
    // Шкала /8: 8 огней = белый. Остальные стадии пропущены гейтом в
    // encode_stages, композит показывает light_buffer напрямую.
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
            if (dist < pl.pos_radius.w && dot(n, to_light / max(dist, 1e-5)) > 0.0) {
                count += 1.0;
            }
        }
        return vec4f(vec3f(count / 8.0), 1.0);
    }

    var result = vec3f(0.0);

    // Кастомное освещение (SG12): shading model из gbuffer2.b, код ×0.5
    // (RGBA8 unorm). 1+ — граф сам посчитал прямой свет в emissive:
    // пропускаем солнце/точечные/ambient, оставляя движку GI/туман/SSR.
    let shading_model = g2.b * 2.0;
    if (shading_model < 0.25) {
        // Солнце + CSM-тени.
        if (frame.sun_dir.w > 0.0) {
            let l = normalize(frame.sun_dir.xyz);
            var shadow_debug_pos = vec4f(0.0);
            let shadow = sample_shadow(in.uv, world, view_dist, &shadow_debug_pos);
            // Диагностика (misc.w): 1 — видимость, 2 — каскадный z, 3 — uv/каскад.
            let dbg = frame.misc.w;
            if (dbg > 0.5 && dbg < 1.5) {
                return vec4f(vec3f(shadow), 1.0);
            }
            if (dbg >= 1.5 && dbg < 2.5) {
                return vec4f(vec3f(clamp(shadow_debug_pos.z, 0.0, 1.0)), 1.0);
            }
            if (dbg >= 2.5) {
                return vec4f(shadow_debug_pos.xy, shadow_debug_pos.w * 0.25, 1.0);
            }
            let radiance = frame.sun_color.rgb * frame.sun_dir.w;
            // frame.shadows.x — сила тени: 0 = теней нет, но солнце горит
            // (shadow = 1 повсюду); фототест A/B. Дебаг-выходы выше остаются
            // сырым полем марша.
            let sun_shadow = mix(1.0, shadow, frame.shadows.x);
            result += shade(n, l, v, f0, rough, albedo, metal) * radiance * sun_shadow;
            // Backlight (SG-T2): view-аппроксимация «тонкой пластины»
            // (GDC 2010, Approximating Translucency) — свет за точкой
            // относительно зрителя, БЕЗ нормали: карточки листвы экспортёров
            // сплошь с «нормалью вверх» (под ветер), -dot(n,l) на них ноль.
            // Гаснет в тени (марш к солнцу упирается в чужой окклюдер);
            // собственная карточка себя не перекрывает — точка на той же
            // плоскости, что её глубина в атласе. Тени выключены (или сила 0)
            // → sun_shadow = 1, просвет везде. trans==0 гасит термин сам.
            let back = pow(saturate(dot(v, -l)), 2.0);
            // Защита от двойного счёта: грань, уже ловящая прямой солнечный
            // свет (кромки/завороты ткани), не получает ещё и просвет —
            // иначе прямой+backlight стекуются (маска × GAIN 6) и блюм
            // разносит пиксель. Нормали листвы «вверх» дают dot≈0 — ворот
            // их не трогает.
            let back_gate = 1.0 - saturate(dot(n, l));
            result += albedo * trans * back * back_gate * radiance * sun_shadow * SSS_GAIN;
        }

        // Точечные света через кластеры (фаза 3, приём Bevy): пиксель шейдит
        // только огни своего кластера 16×16×16 (с 38b — индексированные
        // списки: счётчик + индексы, без перебора 32 бит).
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
            let r = pl.pos_radius.w;
            if (dist < r) {
                let l = to_light / dist;
                // Тени точечных (38d): атлас граней, линейная глубина.
                let shadow = point_shadow_factor(world, n, pl, point_atlas, point_cmp);
                // Backlight точечных (SG-T2) слагаемым того же накопления —
                // импортер свободных графов держит одно += на if; view-формула
                // та же, что у солнца (нормали листвы «вверх»). Теневой запрос
                // БЕЗ смещения (нулевой нормаль): бэкфейсу acne не страшен —
                // его собственная глубина равна пробе (bias 0.004 в z_ref
                // уже проходит), а смещение у разрывов глубины (край проёма)
                // читает соседние тексели и даёт полосатый вердикт. Чужой
                // окклюдер между огнём и поверхностью гасит термин.
                let back = pow(saturate(dot(v, -l)), 2.0);
                let back_shadow = point_shadow_factor(world, vec3f(0.0), pl, point_atlas, point_cmp);
                // Тот же ворот от двойного счёта, что у солнца выше.
                let back_gate = 1.0 - saturate(dot(n, l));
                result += shade(n, l, v, f0, rough, albedo, metal) * pl.color.rgb
                    * point_light_falloff(dist, r) * spot_factor(pl, l) * shadow
                    + albedo * trans * back * back_gate * pl.color.rgb
                        * point_light_falloff(dist, r) * spot_factor(pl, l)
                        * back_shadow * SSS_GAIN;
            }
        }

        // Ambient: запечённый объём проб (APV) вместо hemi, когда объём
        // покрывает точку; в режиме ProbeVolume ambient гасим полностью —
        // индирект приходит через gi_apply (иначе двойной счёт).
        if (frame.gi_accum.z > 0.5) {
            // Объём проб как GI-режим: ambient здесь не нужен.
        } else if (probe_has_volume() && probe_contains(world)) {
            result += probe_irradiance(world, n) * albedo * ao;
        } else {
            let hemi = mix(frame.ambient_ground.rgb, frame.ambient_sky.rgb, n.y * 0.5 + 0.5);
            result += hemi * albedo * ao;
        }
    }

    return vec4f(result, 1.0);
}
