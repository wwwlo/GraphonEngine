// TAA: сглаживание накоплением истории. Джиттер применяется к проекции на CPU
// (Гальтон 2/3, 8 фаз); репроекция — по velocity-буферу (геометрия) или
// prev_view_proj (небо); история клампится в 3×3 min/max окрестность текущего
// кадра (Salvi-style bounding box). Дисокклюзии (смена объекта под
// репроецированным пикселем) давятся валидацией по глубине/нормали/id
// прошлого кадра — кламп чужую историю не сбрасывает (silhouette-ghost).
// Исключение — бит 30 mask (MASK_BIT_ALPHA_HASH, hashed alpha): покрытие
// силуэта там само по себе флипает от кадра к кадру, строгая валидация
// сбрасывала бы историю на каждом флипе (мерцание вблизи) — см. ниже.
// Ping-pong: history(A) → out(B), на следующем кадре наоборот.

#import "common.wgsl"

@group(1) @binding(0) var current: texture_2d<f32>;
@group(1) @binding(1) var history: texture_2d<f32>;
@group(1) @binding(2) var taa_sampler: sampler;
@group(1) @binding(3) var g_depth: texture_depth_2d;
@group(1) @binding(4) var velocity_tex: texture_2d<f32>;
// Дисокклюзионная валидация (как cs_resolve в pathtrace.wgsl): глубина и
// id-маска ПРОШЛОГО кадра (снимки конца TAA-стадии — passes/taa.rs), маска и
// нормаль текущего (обе точки — текущий кадр, прокси прошлой геометрии).
@group(1) @binding(5) var taa_depth_hist: texture_depth_2d;
@group(1) @binding(6) var taa_id_hist: texture_2d<u32>;
@group(1) @binding(7) var g_mask: texture_2d<u32>;
@group(1) @binding(8) var g_normal_rough: texture_2d<f32>;
// Первые два vec4 FogParams: wind.w — метрика движения камеры, как в
// fog_scatter. Полный буфер общий, TAA читает только нужный префикс.
struct FogMotionParams {
    info: vec4f,
    wind: vec4f,
}
@group(1) @binding(9) var<uniform> fog_motion: FogMotionParams;
@group(1) @binding(10) var fog_mask: texture_2d<f32>;
// Transparent layers store premultiplied NDC motion (xy) and union alpha.
@group(1) @binding(11) var transparent_motion_tex: texture_2d<f32>;

// Относительный допуск глубины (× (1+vel_px)) и минимальный cos нормалей —
// те же числа, что в pathtrace.wgsl.
const TAA_DEPTH_THR: f32 = 0.1;
const TAA_NORMAL_MIN: f32 = 0.8;

@fragment
fn fs_taa(in: VsOut) -> @location(0) vec4f {
    let cur = textureSampleLevel(current, taa_sampler, in.uv, 0);
    // У тумана собственная froxel-история и параллакс, отличный от velocity
    // геометрии/неба. При движении не смешиваем плотные туманные объёмы с
    // чужой TAA-историей; обычные пиксели, прозрачный туман и статичная
    // камера сохраняют прежнее накопление.
    let camera_moving = fog_motion.wind.w >= 0.001; // зеркало FOG_STATIC_EPS
    let fog_amount = textureSampleLevel(fog_mask, taa_sampler, in.uv, 0.0).r;
    let fog_reactive = select(0.0, 1.0, camera_moving && fog_amount > 0.9);
    let alpha = max(frame.taa.x, fog_reactive);

    // Репроекция: для геометрии — velocity-буфер (движущиеся объекты),
    // для неба — камерная (prev_view_proj на дальней точке).
    let dims = textureDimensions(g_depth);
    let dims_f = vec2f(dims);
    let pix = vec2i(in.uv * dims_f);
    let depth = textureLoad(g_depth, pix, 0);
    let transparent_motion = textureLoad(transparent_motion_tex, pix, 0);

    var prev_uv: vec2f;
    if (depth < 1.0) {
        // Геометрия: velocity хранит NDC-дельту (текущий − прошлый клип).
        let vel = textureLoad(velocity_tex, pix, 0).xy;
        let ndc_now = vec2f(in.uv.x, 1.0 - in.uv.y) * 2.0 - 1.0;
        let ndc_prev = ndc_now - vel;
        prev_uv = vec2f(ndc_prev.x * 0.5 + 0.5, 0.5 - ndc_prev.y * 0.5);
    } else {
        // Небо: реконструкция дальней точки луча.
        let world = world_pos(in.uv, 1.0);
        let prev_clip = frame.prev_view_proj * vec4f(world, 1.0);
        let sky_prev_uv = vec2f(
            prev_clip.x / prev_clip.w * 0.5 + 0.5,
            0.5 - prev_clip.y / prev_clip.w * 0.5,
        );
        // On sky pixels the RG16F velocity cannot describe motion of the
        // uncovered sky. Blend camera reprojection with the transparent
        // premultiplied velocity: a=0 retains sky; a=1 uses only glass.
        let coverage = clamp(transparent_motion.a, 0.0, 1.0);
        prev_uv = mix(sky_prev_uv, in.uv, coverage) -
                  transparent_motion.xy * vec2f(0.5, -0.5);
    }

    // История валидна только внутри экрана и при включённом TAA.
    if (alpha >= 1.0 || prev_uv.x < 0.0 || prev_uv.x > 1.0 || prev_uv.y < 0.0 || prev_uv.y > 1.0) {
        return cur;
    }

    // Дисокклюзия: под репроецированным пикселем мог оказаться другой объект.
    // Кламп 3×3 ниже чужую историю НЕ сбрасывает — у силуэта окрестность
    // содержит пиксели самого объекта, и зажатая в их диапазон история даёт
    // «цветной ореол при орбите». Глубина прошлого кадра, нормаль и id:
    // несовпадение любого рубежа = свежий кадр без истории (шум 1 кадр
    // вместо шлейфа из α/(1−α) кадров). Исключение — hashed alpha (бит 30):
    // его покрытие САМО по себе флипает от кадра к кадру (джиттер/движение
    // камеры скользят мировой хэш по экрану), все три рубежа ломались бы
    // каждый флип — силуэт мерцал бы сырым дизером. На hashed-пикселях
    // (текущий ИЛИ прошлый кадр) валидацию релаксим: историю тянет кламп 3×3
    // ниже, а мировой хэш кадро-стабилен — TAA так усредняет покрытие до
    // гладкой альфы (связка Wyman'17 + TAA). Прошлый кадр проверяем тоже:
    // иначе «дырка» силуэта (маска фона) продолжала бы сбрасываться.
    let prev_px = clamp(vec2i(prev_uv * dims_f), vec2i(0), vec2i(dims) - vec2i(1));
    let mask_here = textureLoad(g_mask, pix, 0).x;
    let mask_prev = textureLoad(taa_id_hist, prev_px, 0).x;
    // Decal coverage changed: don't drag old material color beyond its edge.
    if (((mask_here ^ mask_prev) & 1u) != 0u) { return cur; }
    let hashed_here = (mask_here & MASK_BIT_ALPHA_HASH) != 0u;
    let hashed_prev = (mask_prev & MASK_BIT_ALPHA_HASH) != 0u;
    if (!hashed_here && !hashed_prev) {
        if (depth < 1.0) {
            let d_prev = textureLoad(taa_depth_hist, prev_px, 0);
            if (d_prev >= 1.0) {
                return cur; // в прошлом кадре здесь было небо
            }
            let z_here = linear_depth(depth);
            let z_prev = linear_depth(d_prev);
            let vel_px = min(length(textureLoad(velocity_tex, pix, 0).xy * 0.5 * dims_f), 32.0);
            let tol = TAA_DEPTH_THR * z_here * (1.0 + vel_px);
            let n_here = g1_normal_world(textureLoad(g_normal_rough, pix, 0));
            let n_prev = g1_normal_world(textureLoad(g_normal_rough, prev_px, 0));
            let id_here = textureLoad(g_mask, pix, 0).x >> 1u;
            let id_prev = textureLoad(taa_id_hist, prev_px, 0).x >> 1u;
            if (abs(z_prev - z_here) > tol
                || dot(n_here, n_prev) < TAA_NORMAL_MIN
                || id_here != id_prev
            ) {
                return cur;
            }
        } else if (textureLoad(taa_id_hist, prev_px, 0).x != 0u) {
            return cur; // в прошлом кадре здесь была геометрия
        }
    }

    var hist = textureSampleLevel(history, taa_sampler, prev_uv, 0);

    // Клампинг истории в 3×3 min/max текущего кадра — против гостинга.
    var min_c = cur.rgb;
    var max_c = cur.rgb;
    let texel = vec2f(1.0) / vec2f(textureDimensions(current));
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            let c = textureSampleLevel(current, taa_sampler, in.uv + vec2f(f32(x), f32(y)) * texel, 0).rgb;
            min_c = min(min_c, c);
            max_c = max(max_c, c);
        }
    }
    // WGSL не позволяет присваивание в свиззл — пересобираем vec4.
    let clamped = clamp(hist.rgb, min_c - vec3f(0.02), max_c + vec3f(0.02));
    hist = vec4f(clamped, hist.a);

    return vec4f(mix(hist.rgb, cur.rgb, alpha), 1.0);
}
