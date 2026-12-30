// ssr_accumulate — темпоральный накопитель SSR (план «аналог HDRP»,
// Этап 3): отдельная история от финального TAA, чтобы шум стохастического
// SSR сходился без цветового клампа 3×3 (кламп TAA режет валидную
// историю на грубом отражении — призрачность всего кадра ради SSR).
//
// Накапливается ТОЛЬКО дельта отражения (reflect − light_buffer), а не
// весь кадр: reflect = scene + отражение, и накопление полного кадра
// давало второй, более слабый TAA (без дисокклюзионной валидации и
// клампа 3×3) — сильнейший шлейф на небе и силуэтах при движении камеры
// (баг 2026-11-24). Дельта на небе тождественно нулевая (SSR там
// passthrough, miss=0 — фолбэк его не трогает), поэтому небесная ветка
// репроекции не нужна вовсе; сцену фильтрует только финальный TAA.
// История дельты — ssr_delta_a/b; композит (scene + накопленная дельта)
// пишется в ssr_hist_a/b — потребители (gi_apply/gi_trace b0, дебаг-вью
// 48 через composite) читают композит всегда и не меняются.
// Репроекция дельты — velocity поверхности (отражение живёт на ней),
// идиома fs_taa; бленд по α с speed rejection и NaN-guard'ом.
// Два режима (2026-11-28): temporal включён — история ограничена тремя
// сэмплами (счётчик N=1..3 в alpha RGBA16F ssr_delta, α=1/N плюс speed
// rejection); temporal выключен — однокадровый 3×3-денойз без чтения
// истории, variance-adaptive сила и firefly clamp. Reset всегда отдаёт
// текущий кадр с пространственным фильтром, а не сырой 1-spp.
// Ping-pong ssr_delta/ssr_hist по паритету кадра (как taa_a/b).
// Лёгкий пространственный денойз: до репроекции свежая
// дельта фильтруется с edge-stop по глубине, нормали,
// roughness и object id; фильтр плавно усиливается с rough 0.2 до 0.5,
// поэтому узкие лобы полированных материалов не размываются постоянно. Те же
// тапы дают среднее/дисперсию для clamp истории (μ ± 1.5σ), поэтому
// отдельного полноэкранного пасса и чтения окрестности 9×9 нет.

#import "common.wgsl"

// Лёгкий SSR-денойз внутри уже существующего пасса: 5/9-tap edge-aware
// фильтр свежей дельты + variance-clamp истории. A/B: GRAPHON_SSR_SPATIAL=0
// подменяет константу на уровне пайплайна и сохраняет temporal-only путь.
const SSR_SPATIAL: bool = true;
// До 0.2 фильтр выключен, от 0.2 до 0.5 сила плавно растёт: узкие лобы
// полированных материалов не получают постоянный пространственный blur.
const SSR_SPATIAL_ROUGH_MIN: f32 = 0.2;
const SSR_SPATIAL_ROUGH_FULL: f32 = 0.5;
const SSR_HISTORY_SIGMA: f32 = 1.5;
const SSR_HISTORY_MAX_SAMPLES: f32 = 3.0;
const SSR_RESET_VELOCITY_PX: f32 = 16.0;
const SSR_FIREFLY_MEDIAN_GAIN: f32 = 6.0;

fn ssr_luma(c: vec3f) -> f32 {
    return dot(c, vec3f(0.2126, 0.7152, 0.0722));
}

@group(1) @binding(0) var current: texture_2d<f32>;   // reflect (scene + SSR + фолбэк)
@group(1) @binding(1) var history: texture_2d<f32>;   // дельта кадра N−1 (ping-pong)
@group(1) @binding(2) var acc_sampler: sampler;
@group(1) @binding(3) var g_depth: texture_depth_2d; // паритет velocity (fs_taa)
@group(1) @binding(4) var velocity_tex: texture_2d<f32>;
// x = reset/выключенный SSR, y = базовый α истории, z = коэффициент speed
// rejection (α += vel_px·z), w = однокадровый режим (без чтения истории).
@group(1) @binding(5) var<uniform> acc_params: vec4f;
@group(1) @binding(6) var scene_pre: texture_2d<f32>; // light_buffer (сцена до SSR)
// Геометрические edge-stop'ы пространственного фильтра. Альбедо нужен для
// декода roughness в режимах RG16/RGB10A2, mask — запрет смешивания объектов.
@group(1) @binding(7) var g_albedo_ao: texture_2d<f32>;
@group(1) @binding(8) var g_normal_rough: texture_2d<f32>;
@group(1) @binding(9) var g_mask: texture_2d<u32>;
@group(1) @binding(10) var g_metal: texture_2d<f32>;

struct SpatialDelta {
    value: vec3f,  // отфильтрованная дельта текущего кадра
    mean: vec3f,   // локальное среднее для history clamp
    sigma: vec3f,  // локальное стандартное отклонение по RGB
    filtered: bool,  // есть хотя бы один принятый соседний тап
}

// Temporal: пять тапов (центр ±X ±Y); однокадровый: те же оси + углы 3×3.
// Без отдельного полноэкранного прохода и без фильтрации базового цвета сцены.
// Те же сэмплы дают моменты для адаптивной силы и ограничения истории.
fn filter_spatial_delta(
    pix: vec2i, depth: f32, raw: vec3f, single_frame: bool,
) -> SpatialDelta {
    var out = SpatialDelta(raw, raw, vec3f(0.0), false);
    let dims = vec2i(textureDimensions(g_depth));
    let g0_c = textureLoad(g_albedo_ao, pix, 0);
    let g1_c = textureLoad(g_normal_rough, pix, 0);
    let rough_c = g1_rough(g0_c, g1_c);
    if (rough_c < SSR_SPATIAL_ROUGH_MIN) {
        return out; // зеркало: сохраняем резкость и не тратим тапы
    }

    let n_c = g1_normal(g1_c);
    let z_c = linear_depth(depth);
    let id_c = (textureLoad(g_mask, pix, 0).x >> 1u) & 0x00ffffffu;
    let radius = 1 + i32(floor(rough_c * 2.0));
    var offsets = array<vec2i, 9>(
        vec2i(0, 0), vec2i(-1, 0), vec2i(1, 0), vec2i(0, -1), vec2i(0, 1),
        vec2i(-1, -1), vec2i(1, -1), vec2i(-1, 1), vec2i(1, 1),
    );
    let tap_count = select(5u, 9u, single_frame);
    var sum = vec3f(0.0);
    var sum_sq = vec3f(0.0);
    var w_sum = 0.0;
    var support = 0.0;
    var values = array<vec3f, 9>();
    var weights = array<f32, 9>();
    var valid_count = 0u;

    for (var i = 0u; i < tap_count; i++) {
        let q = pix + offsets[i] * radius;
        if (q.x < 0 || q.y < 0 || q.x >= dims.x || q.y >= dims.y) {
            continue; // не дублируем центр на границе кадра
        }
        var d = depth;
        var g0 = g0_c;
        var g1 = g1_c;
        var id = id_c;
        if (i > 0u) {
            d = textureLoad(g_depth, q, 0);
            g0 = textureLoad(g_albedo_ao, q, 0);
            g1 = textureLoad(g_normal_rough, q, 0);
            id = (textureLoad(g_mask, q, 0).x >> 1u) & 0x00ffffffu;
        }
        if (d >= 1.0 || id != id_c || !ssr_receiver_enabled(textureLoad(g_metal, q, 0))) {
            continue;
        }
        let z = linear_depth(d);
        let w_depth = exp(-abs(z - z_c) / (0.02 * max(z_c, 0.1) + 0.001));
        let w_normal = pow(max(dot(n_c, g1_normal(g1)), 0.0), 16.0);
        let w_rough = exp(-abs(g1_rough(g0, g1) - rough_c) * 16.0);
        let w = w_depth * w_normal * w_rough;
        if (w <= 1e-5) {
            continue;
        }
        var delta = raw;
        if (i > 0u) {
            delta = textureLoad(current, q, 0).rgb - textureLoad(scene_pre, q, 0).rgb;
        }
        values[i] = delta;
        weights[i] = w;
        valid_count += 1u;
        sum += delta * w;
        sum_sq += delta * delta * w;
        w_sum += w;
        if (i > 0u) {
            support += 1.0;
        }
    }

    var mean = sum / max(w_sum, 1e-5);
    var sigma = sqrt(max(sum_sq / max(w_sum, 1e-5) - mean * mean, vec3f(0.0)));
    let rough_strength = smoothstep(SSR_SPATIAL_ROUGH_MIN, SSR_SPATIAL_ROUGH_FULL, rough_c);
    var strength = rough_strength;
    var filtered_raw = raw;
    if (single_frame) {
        // Робастный firefly clamp: медиана яркости 3×3 не раздувается от
        // одного яркого луча. Ограничиваются ВСЕ тапы до повторного mean/σ;
        // работа идёт над регистровым массивом, повторных чтений нет.
        var lumas = array<f32, 9>();
        for (var i = 0u; i < tap_count; i++) {
            lumas[i] = select(-1e30, max(ssr_luma(values[i]), 0.0), weights[i] > 0.0);
        }
        for (var i = 0u; i < tap_count; i++) {
            for (var j = i + 1u; j < tap_count; j++) {
                if (lumas[j] < lumas[i]) {
                    let tmp = lumas[i];
                    lumas[i] = lumas[j];
                    lumas[j] = tmp;
                }
            }
        }
        let invalid = tap_count - valid_count;
        let median = lumas[invalid + (valid_count - 1u) / 2u];
        let firefly_limit = 0.02 + SSR_FIREFLY_MEDIAN_GAIN * median;
        var clean_sum = vec3f(0.0);
        var clean_sum_sq = vec3f(0.0);
        for (var i = 0u; i < tap_count; i++) {
            if (weights[i] <= 0.0) {
                continue;
            }
            let luma = max(ssr_luma(values[i]), 0.0);
            let clean = values[i] * min(1.0, firefly_limit / max(luma, 1e-4));
            clean_sum += clean * weights[i];
            clean_sum_sq += clean * clean * weights[i];
        }
        mean = clean_sum / max(w_sum, 1e-5);
        sigma = sqrt(max(clean_sum_sq / max(w_sum, 1e-5) - mean * mean, vec3f(0.0)));
        // Без истории дисперсия самой окрестности усиливает фильтр только
        // на шумных участках; σ/|μ| не зависит от абсолютной яркости HDR.
        let mean_luma = max(ssr_luma(mean), 0.0);
        let sigma_luma = max(ssr_luma(sigma), 0.0);
        let noise_ratio = sigma_luma / (mean_luma + 0.01);
        let variance_strength = smoothstep(0.08, 0.35, noise_ratio);
        strength = max(rough_strength, variance_strength);
        // Тот же предел у центра: цвет сохраняется масштабированием RGB.
        let raw_luma = max(ssr_luma(raw), 0.0);
        filtered_raw = raw * min(1.0, firefly_limit / max(raw_luma, 1e-4));
    }
    out.value = mix(filtered_raw, mean, strength);
    out.mean = mean;
    out.sigma = sigma;
    out.filtered = support > 0.5 && all(mean == mean) && all(sigma == sigma);
    return out;
}

struct AccOut {
    @location(0) delta: vec4f, // история дельты (ssr_delta)
    @location(1) color: vec4f, // композит scene + дельта (ssr_hist, потребители)
}

@fragment
fn fs_ssr_accumulate(in: VsOut) -> AccOut {
    let dims = textureDimensions(g_depth);
    let dims_f = vec2f(dims);
    let pix = vec2i(in.uv * dims_f);
    let cur = textureLoad(current, pix, 0);
    let base = textureLoad(scene_pre, pix, 0);
    let raw_delta = cur.rgb - base.rgb;

    let depth = textureLoad(g_depth, pix, 0);
    if (depth >= 1.0) {
        // Небо: дельта ≡ 0 (cur == base побитово) — история не нужна,
        // камерная репроекция и утечки дельты у горизонта исключены.
        return AccOut(vec4f(raw_delta, 1.0), vec4f(cur.rgb, 1.0));
    }

    if (!ssr_receiver_enabled(textureLoad(g_metal, pix, 0))) {
        // Keep this frame's IBL/probe result but never reintroduce old SSR history.
        return AccOut(vec4f(raw_delta, 0.0), vec4f(cur.rgb, 1.0));
    }

    let single_frame = acc_params.w > 0.5;
    var spatial = SpatialDelta(raw_delta, raw_delta, vec3f(0.0), false);
    if (SSR_SPATIAL && any(raw_delta != vec3f(0.0))) {
        spatial = filter_spatial_delta(pix, depth, raw_delta, single_frame);
    }
    let cur_delta = spatial.value;
    if (acc_params.x > 0.5) {
        // Сброс/выключенный SSR: текущий кадр без истории. Пространственный
        // фильтр сохраняется, чтобы первый кадр не был сырым 1-spp шумом.
        return AccOut(
            vec4f(cur_delta, 1.0),
            vec4f(base.rgb + cur_delta, 1.0),
        );
    }

    // Репроекция дельты — velocity поверхности (идиома fs_taa: NDC-дельта
    // текущий − прошлый клип, включает движение камеры).
    let vel = textureLoad(velocity_tex, pix, 0).xy;
    let ndc_now = vec2f(in.uv.x, 1.0 - in.uv.y) * 2.0 - 1.0;
    let ndc_prev = ndc_now - vel;
    let prev_uv = vec2f(ndc_prev.x * 0.5 + 0.5, 0.5 - ndc_prev.y * 0.5);

    var new_delta = cur_delta;
    var new_count = 1.0;
    if (!single_frame
        && prev_uv.x >= 0.0 && prev_uv.x <= 1.0 && prev_uv.y >= 0.0 && prev_uv.y <= 1.0) {
        let hist = textureSampleLevel(history, acc_sampler, prev_uv, 0);
        // NaN-guard проверяет и RGB, и счётчик в alpha.
        if (all(cur_delta == cur_delta) && all(hist == hist) && hist.a >= 1.0) {
            var accepted = hist.rgb;
            if (SSR_SPATIAL && spatial.filtered) {
                // Variance-clamp по тем же тапам: старая история не тащит
                // уже исчезнувшее отражение через дисокклюзию.
                let spread = spatial.sigma * SSR_HISTORY_SIGMA;
                accepted = clamp(
                    hist.rgb,
                    spatial.mean - spread,
                    spatial.mean + spread,
                );
            }
            // История ограничена тремя сэмплами: N=1 при быстром движении,
            // иначе min(N+1, 3), α=1/N. Speed rejection сохраняется поверх.
            let vel_px = min(length(vel * 0.5 * dims_f), 32.0);
            let history_samples = clamp(
                floor(hist.a + 0.5), 1.0, SSR_HISTORY_MAX_SAMPLES,
            );
            var next_samples = min(history_samples + 1.0, SSR_HISTORY_MAX_SAMPLES);
            if (vel_px >= SSR_RESET_VELOCITY_PX) {
                next_samples = 1.0;
            }
            new_count = next_samples;
            let speed_alpha = clamp(
                acc_params.y + vel_px * acc_params.z, acc_params.y, 1.0,
            );
            let a = max(1.0 / next_samples, speed_alpha);
            new_delta = mix(accepted, cur_delta, a);
        }
    }
    return AccOut(
        vec4f(new_delta, new_count),
        vec4f(base.rgb + new_delta, 1.0),
    );
}
