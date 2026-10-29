// Пример архитектуры рукописного post-шейдера (SG16): «кольцевое размытие»
// с ВЛОЖЕННЫМИ циклами. Графовый близнец — example_nested_loop_post.gsg:
// внешний цикл — узел Loop графа, ВНУТРЕННИЙ цикл — узел Loop внутри
// функции ring_blur (.gsf, вызов FunctionCall). Прямая вложенность
// loop-in-loop в одном графе запрещена валидацией (loop-nested) — обход:
// внутренний цикл выносится в .gsf (паттерн «вложенность через функцию»).
// Цепочка пост-графов идёт ДО тонмапа — линейный HDR-домен.
//
// Подключение: настройки сцены → «Пост-графы», контекст-меню (SG16c) или
// GRAPHON_POST_GRAPH=<этот файл>.

#import "common.wgsl"

// ── Бинды: ровно слоты bgl_sg_post (group 1) ──────────────────────────────
@group(1) @binding(0) var scene_color: texture_2d<f32>;
@group(1) @binding(1) var g_depth: texture_depth_2d;
@group(1) @binding(2) var linear_sampler: sampler;

const RINGS = 3u;         // внешний цикл (в графе — узел Loop)
const TAPS = 8u;          // внутренний цикл (в графе — цикл в ring_blur.gsf)
const BASE_RADIUS = 0.003;
const RING_STEP = 0.004;
const INV_TAPS = 1.0 / 24.0; // 1/(RINGS·TAPS) — усреднение суммы

// ── Фрагментная часть: вход VsOut из common (uv — текстурные, y вниз) ─────

@fragment
fn fs_post(in: VsOut) -> @location(0) vec4f {
    let uv = in.uv;
    var sum = vec3f(0.0);
    // Внешний цикл: кольца растущего радиуса.
    for (var ring = 0u; ring < RINGS; ring++) {
        let radius = BASE_RADIUS + f32(ring) * RING_STEP;
        // Внутренний цикл: тапы по окружности кольца.
        for (var tap = 0u; tap < TAPS; tap++) {
            let a = f32(tap) * (6.2831853 / f32(TAPS));
            let offset = vec2f(cos(a), sin(a)) * radius;
            sum += textureSampleLevel(scene_color, linear_sampler, uv + offset, 0.0).rgb;
        }
    }
    return vec4f(sum * INV_TAPS, 1.0);
}
