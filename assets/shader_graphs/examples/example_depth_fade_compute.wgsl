// Пример архитектуры рукописного compute-шейдера (SG16): «затухание дали».
// Демонстрирует COMPUTE-часть: полный экран воркгруппами 8×8, textureLoad
// (сэмплеров в compute нет — спека WGSL), линейную глубину из common,
// запись в ping-pong-цепочку стека. Результат стека едет в rt.ssao —
// этот пример гасит непрямой свет вдали (дёшево против полного GTAO).
//
// Подключение: настройки сцены → «Compute-графы» (заменяет built-in GTAO)
// или GRAPHON_COMPUTE_STACK=<этот файл>.

#import "common.wgsl"

// ── Бинды: ровно слоты bgl_sg_compute (group 1) ───────────────────────────
@group(1) @binding(0) var g_depth: texture_depth_2d;
@group(1) @binding(1) var g_normal_rough: texture_2d<f32>;
@group(1) @binding(2) var g_depth_pyramid: texture_2d<f32>;
@group(1) @binding(3) var chain_in: texture_2d<f32>;
@group(1) @binding(4) var chain_out: texture_storage_2d<rgba8unorm, write>;

const FADE_NEAR = 6.0;      // начало затухания (метры, view-глубина)
const FADE_FAR = 40.0;      // полный уход AO в 0.3
const AO_FLOOR = 0.3;       // сколько непрямого света остаётся вдали

// ── Compute-часть: clamp за экраном обязателен (воркгруппы 8×8) ───────────

@compute @workgroup_size(8, 8, 1)
fn cs_main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let dims = textureDimensions(g_depth);
    if (gid.x >= dims.x || gid.y >= dims.y) {
        return;
    }
    // Глубина → линейная view-дистанция (хелпер common, NDC z ∈ [0,1]).
    let d = textureLoad(g_depth, vec2i(gid.xy), 0);
    let dist = linear_depth(d);
    let fade = mix(1.0, AO_FLOOR, smoothstep(FADE_NEAR, FADE_FAR, dist));

    // Составление со стеком: chain_in — результат предыдущего графа цепочки
    // (для ПЕРВОГО графа стека содержимое не определено — не опирайся на
    // него, либо ставь этот пример вторым). Составление — умножение:
    // let prev = textureLoad(chain_in, vec2i(gid.xy), 0).rgb;
    // textureStore(chain_out, vec2i(gid.xy), vec4f(prev * fade, 1.0));
    textureStore(chain_out, vec2i(gid.xy), vec4f(vec3f(fade), 1.0));
}
