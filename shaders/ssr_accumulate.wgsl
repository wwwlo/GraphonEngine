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
// Режим «копия» (params.x = 1: сброс истории / выключенный накопитель /
// выключенный SSR) пишет дельту кадра и reflect неизменным — A/B-флаг
// GRAPHON_SSR_TEMPORAL=0 даёт бит-паритет прежней картинки.
// Ping-pong ssr_delta/ssr_hist по паритету кадра (как taa_a/b).

#import "common.wgsl"

@group(1) @binding(0) var current: texture_2d<f32>;   // reflect (scene + SSR + фолбэк)
@group(1) @binding(1) var history: texture_2d<f32>;   // дельта кадра N−1 (ping-pong)
@group(1) @binding(2) var acc_sampler: sampler;
@group(1) @binding(3) var g_depth: texture_depth_2d; // паритет velocity (fs_taa)
@group(1) @binding(4) var velocity_tex: texture_2d<f32>;
// x = copy-режим (1 — дельта/reflect текущего кадра), y = базовый α
// истории, z = коэффициент speed rejection (α += vel_px·z), w не используется.
@group(1) @binding(5) var<uniform> acc_params: vec4f;
@group(1) @binding(6) var scene_pre: texture_2d<f32>; // light_buffer (сцена до SSR)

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
    let cur_delta = cur.rgb - base.rgb;

    if (acc_params.x > 0.5) {
        // Копия: сброс/выключенный накопитель — дельта кадра как есть,
        // композит = reflect (бит-паритет голого reflect).
        return AccOut(vec4f(cur_delta, 1.0), vec4f(cur.rgb, 1.0));
    }

    let depth = textureLoad(g_depth, pix, 0);
    if (depth >= 1.0) {
        // Небо: дельта ≡ 0 (cur == base побитово) — история не нужна,
        // камерная репроекция и утечки дельты у горизонта исключены.
        return AccOut(vec4f(cur_delta, 1.0), vec4f(cur.rgb, 1.0));
    }

    // Репроекция дельты — velocity поверхности (идиома fs_taa: NDC-дельта
    // текущий − прошлый клип, включает движение камеры).
    let vel = textureLoad(velocity_tex, pix, 0).xy;
    let ndc_now = vec2f(in.uv.x, 1.0 - in.uv.y) * 2.0 - 1.0;
    let ndc_prev = ndc_now - vel;
    let prev_uv = vec2f(ndc_prev.x * 0.5 + 0.5, 0.5 - ndc_prev.y * 0.5);

    var new_delta = cur_delta;
    if (prev_uv.x >= 0.0 && prev_uv.x <= 1.0 && prev_uv.y >= 0.0 && prev_uv.y <= 1.0) {
        let hist = textureSampleLevel(history, acc_sampler, prev_uv, 0);
        // NaN-guard (паритет HDRP SSR_ACCUMULATE): некорректное значение
        // рвёт накопление навсегда — сбрасываем на текущий кадр.
        if (all(cur_delta == cur_delta) && all(hist.rgb == hist.rgb)) {
            // Speed rejection: скорость пикселя (px/кадр) поднимает вес
            // текущего кадра — движение не тащит за собой историю.
            let vel_px = min(length(vel * 0.5 * dims_f), 32.0);
            let a = clamp(acc_params.y + vel_px * acc_params.z, acc_params.y, 1.0);
            new_delta = mix(hist.rgb, cur_delta, a);
        }
    }
    return AccOut(
        vec4f(new_delta, 1.0),
        vec4f(base.rgb + new_delta, 1.0),
    );
}
