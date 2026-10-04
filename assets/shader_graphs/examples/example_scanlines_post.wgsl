// Пример архитектуры рукописного post-шейдера (SG16): «ретро-линза».
// Демонстрирует ПОСТ-часть: экранное пространство, много тапов scene_color
// (хроматическая аберрация), сканлайны по пиксельной сетке, виньетка, зерно.
// Цепочка пост-графов идёт ДО тонмапа — работаем в линейном HDR-домене:
// операции мультипликативные/аддитивные, никаких clamp до композита.
//
// Подключение: настройки сцены → «Пост-графы», контекст-меню (SG16c) или
// GRAPHON_POST_GRAPH=<этот файл>.

#import "common.wgsl"

// ── Бинды: ровно слоты bgl_sg_post (group 1) ──────────────────────────────
@group(1) @binding(0) var scene_color: texture_2d<f32>;
@group(1) @binding(1) var g_depth: texture_depth_2d;
@group(1) @binding(2) var linear_sampler: sampler;

const CA_STRENGTH = 0.0035;      // радиальный сдвиг каналов (доли экрана)
const SCAN_PERIOD = 3.14159;     // полосы каждые 2 пикселя
const SCAN_DEPTH = 0.08;
const VIGNETTE_STRENGTH = 0.35;
const GRAIN_AMPLITUDE = 0.015;

// ── Фрагментная часть: вход VsOut из common (uv — текстурные, y вниз) ─────

@fragment
fn fs_post(in: VsOut) -> @location(0) vec4f {
    let uv = in.uv;
    let res = vec2f(textureDimensions(scene_color));
    let centered = uv - vec2f(0.5);

    // Хроматическая аберрация: каналы расходятся от центра. Три тапа
    // textureSampleLevel — безусловно (divergent flow запрещён).
    let r = textureSampleLevel(scene_color, linear_sampler, uv - centered * CA_STRENGTH, 0.0).r;
    let g = textureSampleLevel(scene_color, linear_sampler, uv, 0.0).g;
    let b = textureSampleLevel(scene_color, linear_sampler, uv + centered * CA_STRENGTH, 0.0).b;
    var col = vec3f(r, g, b);

    // Сканлайны по пиксельной сетке: мультипликатор — в HDR не «зажимаем».
    let scan = 1.0 - SCAN_DEPTH * (0.5 + 0.5 * sin(uv.y * res.y * SCAN_PERIOD));
    col *= scan;

    // Виньетка по квадрату дистанции от центра.
    let d = length(centered) * 1.2;
    col *= 1.0 - VIGNETTE_STRENGTH * d * d;

    // Зерно: hash12 из common (целочисленный, без sin) по пикселям.
    col += (hash12(uv * res) - 0.5) * GRAIN_AMPLITUDE;

    return vec4f(col, 1.0);
}
