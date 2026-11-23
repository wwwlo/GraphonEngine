// SSR (фаза 3): screen-space отражения. Мапч отражённого луча по глубине
// + бинарный рефайн; цвет — из LightBuffer (сцена до тумана). Выход:
// reflect = scene + отражение (френель по f0 = mix(0.04, albedo, metal)).
// Этап 2 плана отражений (2026-11-22): жёсткий гейт rough ≤ 0.35 снят —
// направление луча джиттерится внутри GGX-лобы ∝ roughness (blue-noise
// tap + сдвиг по номеру кадра, усреднение даёт итоговый TAA: пасс до
// TAA, отдельное накопление не нужно). Грубые поверхности отражают наравне
// с гладкими; толщина полосы попадания растёт с rough (след конуса).
// Фаза 5c (Tiny Glade §9): вторым таргетом пишется маска промахов —
// compute-компакция собирает их в список, и BVH-фолбэк трассирует только
// промахи (см. ssr_fallback.wgsl).

#import "common.wgsl"

@group(1) @binding(0) var scene: texture_2d<f32>;
@group(1) @binding(1) var g_depth: texture_depth_2d;
@group(1) @binding(2) var g_normal_rough: texture_2d<f32>;
@group(1) @binding(3) var g_metal: texture_2d<f32>;
@group(1) @binding(4) var linear_sampler: sampler;
// g0 нужен для шероховатости в режимах RG16/RGB10A2 (там она в g0.a —
// общий декод g1_rough; в режиме 0 читается g1.b) и для альбедо металлов
// (окраска F0 отражения, паритет с shading.wgsl).
@group(1) @binding(5) var g_albedo_ao: texture_2d<f32>;
// Blue-noise тайл 64² (R8, Repeat) — джиттер луча. Спатиотемпоральная
// пара (u,v) — два тапа (второй — пол-плитки в сторону) + золотая фаза
// по кадру из frame.shadows.y (идиома shadow.wgsl, Wolfe 2021): паттерн
// эволюционирует на месте, а не скользит по экрану — целочисленный сдвиг
// тайла давал когерентный дрейф шума в верхний левый угол.
@group(1) @binding(6) var blue_noise: texture_2d<f32>;

struct SsOut {
    @location(0) color: vec4f,   // reflect = scene + отражение
    @location(1) miss: f32,      // маска промахов для BVH-фолбэка
};

// Джиттер отражённого направления внутри GGX-лобы ∝ a2 (rough⁴) — тот же
// estimator, что и префильтр IBL (env_spec_bake.importance_ggx, зеркало):
// MC-оценка конусного интеграла, усредняемая TAA по кадрам.
fn cone_jitter(d: vec3f, xi: vec2f, a2: f32) -> vec3f {
    let phi = 6.28318530718 * xi.x;
    let cos_th = sqrt((1.0 - xi.y) / (1.0 + (a2 - 1.0) * xi.y));
    let sin_th = sqrt(max(0.0, 1.0 - cos_th * cos_th));
    let t = normalize(cross(
        select(vec3f(0.0, 1.0, 0.0), vec3f(1.0, 0.0, 0.0), abs(d.y) > 0.999),
        d,
    ));
    let b = cross(d, t);
    let h = t * (sin_th * cos(phi)) + b * (sin_th * sin(phi)) + d * cos_th;
    return normalize(2.0 * dot(d, h) * h - d);
}

@fragment
fn fs_ssr(in: VsOut) -> SsOut {
    var out: SsOut;
    out.color = vec4f(0.0);
    out.miss = 0.0;

    let color = textureSampleLevel(scene, linear_sampler, in.uv, 0).rgb;
    let dims = textureDimensions(g_depth);
    let pix = vec2i(in.uv * vec2f(dims));
    let depth = textureLoad(g_depth, pix, 0);
    if (depth >= 1.0 || frame.post.y < 0.5) {
        out.color = vec4f(color, 1.0);
        return out; // небо/выключен: passthrough
    }

    let g0 = textureSampleLevel(g_albedo_ao, linear_sampler, in.uv, 0);
    let g1 = textureSampleLevel(g_normal_rough, linear_sampler, in.uv, 0);
    let rough = g1_rough(g0, g1);

    let p_view = view_pos(in.uv, depth);
    let n_view = g1_normal(g1);
    let v_dir = normalize(-p_view);
    // Микрофасетное отражение вокруг идеального: джиттер ∝ roughness.
    // a2 = rough⁴ — та же кривая, что у IBL-префильтра (lod=rough*7).
    let a2 = pow(max(rough, 0.045), 4.0);
    // Спатиотемпоральный джиттер: blue-noise по пространству + золотая
    // фаза по кадрам. Фазы ξx/ξy — разные иррациональные шаги, пара
    // декоррелирована и в пространстве (пол-плитки), и во времени.
    let bn_uv = in.pos.xy / 64.0;
    let bn = vec2f(
        textureSampleLevel(blue_noise, linear_sampler, bn_uv, 0.0).r,
        textureSampleLevel(blue_noise, linear_sampler, bn_uv + vec2f(0.5, 0.31), 0.0).r,
    );
    let xi = vec2f(
        fract(bn.x + frame.shadows.y * 0.61803398875),
        fract(bn.y + frame.shadows.y * 0.38196601125),
    );
    let r_dir = cone_jitter(normalize(reflect(-v_dir, n_view)), xi, a2);
    if (r_dir.z > -0.05) {
        // Отражённый луч уходит за верхнюю кромку экрана — попадание
        // невозможно; цвет сцены passthrough, промах — на BVH-фолбэк
        // (env-куб / прокси, см. ssr_fallback.wgsl).
        out.color = vec4f(color, 1.0);
        out.miss = 1.0;
        return out;
    }

    // Мапч: квадратичный шаг; толщина полосы попадания растёт с дистанцией
    // и с rough (след конуса: грубый луч «промахивается» мимо тонких
    // граней, полоса должна его покрывать).
    let band_gain = 1.0 + rough * 2.0;
    var hit_uv = vec2f(-1.0);
    var march = p_view;
    for (var i = 1; i <= 32; i++) {
        let t = 0.04 * f32(i * i);
        let prev = march;
        march = p_view + r_dir * t;
        let uv = project_to_uv(march);
        if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0) {
            break;
        }
        let sp = vec2i(uv * vec2f(dims));
        let sd = textureLoad(g_depth, sp, 0);
        if (sd >= 1.0) {
            continue;
        }
        let sz = view_pos(uv, sd).z;
        // Пересечение: луч перешёл через поверхность (знак разности сменился),
        // не улетев дальше полосы толщины.
        let band = (0.5 + 0.05 * t) * band_gain;
        if ((prev.z - sz) * (march.z - sz) < 0.0 && abs(march.z - sz) < band) {
            hit_uv = uv;
            break;
        }
    }

    // Бинарный рефайн: 5 итераций между последним шагом и промахом.
    if (hit_uv.x >= 0.0) {
        var lo = p_view;
        var hi = march;
        for (var i = 0; i < 5; i++) {
            let mid = (lo + hi) * 0.5;
            let uv = project_to_uv(mid);
            let sp = vec2i(uv * vec2f(dims));
            let sd = textureLoad(g_depth, sp, 0);
            var sz = -1e5;
            if (sd < 1.0) {
                sz = view_pos(uv, sd).z;
            }
            if (mid.z > sz) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        hit_uv = project_to_uv((lo + hi) * 0.5);
    }

    var reflection = vec3f(0.0);
    out.miss = 1.0; // марч не нашёл попадание — фолбэк разберётся
    if (hit_uv.x >= 0.0) {
        out.miss = 0.0;
        let g2 = textureSampleLevel(g_metal, linear_sampler, in.uv, 0);
        let metal = g2.r;
        // F0 металла окрашивается альбедо — паритет с shading.wgsl.
        let f0 = mix(vec3f(0.04), g0.rgb, metal);
        // Френель Шлика по углу взгляда.
        let cos_theta = clamp(dot(n_view, v_dir), 0.0, 1.0);
        let fresnel = fresnel_schlick(cos_theta, f0);

        let reflected = textureSampleLevel(scene, linear_sampler, hit_uv, 0).rgb;
        reflection = reflected * fresnel * edge_fade(hit_uv, 6.0);
    }

    out.color = vec4f(color + reflection, 1.0);
    return out;
}
