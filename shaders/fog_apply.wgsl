// Интеграция тумана по лучу: march по срезам фроксель-объёма,
// inscatter с транссмиттансом. Пишет fogged = T·scene + Σ inscatter.
// Небо (depth=1) тоже туманится — атмосферная перспектива.
//
// Сетка тома по Z линейна по [near, min(cam_far, fog.max_distance)]
// (слот wind.z FogParams — единая точка правды с fog_scatter.wgsl и
// reset-ключом fog_scene_key): марш в пространстве тома, луч кончается
// на дальности тома (дальше — транссмиттанс зафиксирован, тумана нет).

#import "common.wgsl"

struct FogApplyOut {
    @location(0) color: vec4f,
    @location(1) mask: f32,
}

// Interleaved gradient noise (Jimenez): пространственно низкочастотный
// синий дизер-паттерн — подходит для смещения фазы марша (белый хэш дал бы
// видимую пиксельную структуру).
fn ign(p: vec3f) -> f32 {
    return fract(52.9829189 * fract(0.06711056 * p.x + 0.00583715 * p.y + 0.00623 * p.z));
}

// Дальность тома (wind.z) — тот же FogParams, что в fog_scatter.wgsl
// (поля info/hm1/hm2/bands интегратору не нужны; читаются wind.z и sky).
// Порядок полей = порядок записи на CPU (renderer_prepare.rs).
struct FogParams {
    info: vec4f,
    wind: vec4f,
    hm1: vec4f,
    hm2: vec4f,
    bands: array<vec4f, 8>,
    sky: vec4f,
}

@group(1) @binding(0) var volume: texture_3d<f32>;
@group(1) @binding(1) var vol_sampler: sampler;
@group(1) @binding(2) var g_depth: texture_depth_2d;
@group(1) @binding(3) var scene: texture_2d<f32>;
@group(1) @binding(4) var<uniform> fog_params: FogParams;

@fragment
fn fs_fog_apply(in: VsOut) -> FogApplyOut {
    let dims = textureDimensions(g_depth);
    let pix = vec2i(in.uv * vec2f(dims));
    let depth = textureLoad(g_depth, pix, 0);

    let near = frame.misc.x;
    let cam_far = frame.misc.y;
    let fog_far = fog_params.wind.z;
    let vol_slices = f32(textureDimensions(volume).z);

    // Небо (depth=1): наложение тумана выбирается режимом fog_params.sky.x:
    // 0 — выкл: env-небо (HDRI/шейдер-граф, frame.sky.x > 0) без тумана,
    //     как раньше (equirect несёт собственную атмосферу, полный марш
    //     заливал горизонт в молоко);
    // 1 — смешивание: полный туман смешивается с сырым небом по sky.y;
    // 2 — как процедурное: env-небо туманится тем же маршем.
    // Процедурное небо (frame.sky.x == 0) туманится всегда — режимы его
    // не касаются.
    let env_sky = frame.sky.x > 0.0 && depth >= 1.0;
    if (env_sky && fog_params.sky.x < 0.5) {
        let sky = textureSampleLevel(scene, vol_sampler, in.uv, 0).rgb;
        return FogApplyOut(vec4f(sky, 1.0), 0.0);
    }

    // Глубина конца луча: фрагмент или бесконечность (небо — cam_far,
    // дальше дальности тома всё равно clamp'ится).
    var frag_view_z = cam_far;
    if (depth < 1.0) {
        frag_view_z = linear_depth(depth);
    }
    // Конец луча в долях дальности тома: небо и дальняя геометрия
    // (за пределами тома) дают 1 — march по всем срезам.
    let frag_nd = clamp((frag_view_z - near) / (fog_far - near), 0.0, 1.0);

    // Статический per-pixel IGN: туман уже накоплен во froxel-объёме, а
    // reactive TAA не усредняет его повторно. Кадровой член здесь давал
    // самостоятельное дрожание и экранные полосы при движении камеры.
    let jz = ign(vec3f(vec2f(pix), 0.0)) - 0.5;
    var inscatter = vec3f(0.0);
    var transmittance = 1.0;
    // Convert view-Z slice thickness to metres along the pixel ray.
    let ray_scale = length(frustum_ray_view(in.uv));
    for (var i = 0; i < i32(vol_slices); i++) {
        let nd0 = f32(i) / vol_slices;
        let nd1 = f32(i + 1) / vol_slices;
        // Сегмент луча внутри среза (отсечение до глубины фрагмента).
        let s0 = max(nd0, 0.0);
        let s1 = min(nd1, frag_nd);
        let seg_nd = s1 - s0;
        if (seg_nd <= 0.0) {
            continue;
        }

        let froxel = textureSampleLevel(
            volume,
            vol_sampler,
            vec3f(in.uv, (f32(i) + 0.5 + jz) / vol_slices),
            0.0,
        );
        let seg_meters = seg_nd * (fog_far - near) * ray_scale;
        let extinction = max(froxel.a, 0.0);
        let step_trans = exp(-extinction * seg_meters);
        // Analytic integration of constant coefficients within a froxel:
        // L += T * J * (1 - exp(-sigma_t * ds)) / sigma_t.
        // Euler's J * ds over-brightened dense media and violated the
        // Beer-Lambert contract already used by local Shader Graph Volume.
        let integrated_distance = select(
            seg_meters,
            (1.0 - step_trans) / max(extinction, 1e-6),
            extinction > 1e-6,
        );
        inscatter += transmittance * max(froxel.rgb, vec3f(0.0)) * integrated_distance;
        transmittance *= step_trans;
    }

    let raw = textureSampleLevel(scene, vol_sampler, in.uv, 0).rgb;
    var out = transmittance * raw + inscatter;
    // Отдельный R8 attachment — доля тумана для reactive TAA: у объёма
    // собственный параллакс, его нельзя накапливать по velocity геометрии/неба.
    var fog_amount = 1.0 - transmittance;
    // Смешивание: сырое небо против полностью затуманенного по sky.y.
    if (env_sky && fog_params.sky.x < 1.5) {
        let sky_blend = clamp(fog_params.sky.y, 0.0, 1.0);
        out = mix(raw, out, sky_blend);
        fog_amount *= sky_blend;
    }
    return FogApplyOut(vec4f(out, 1.0), clamp(fog_amount, 0.0, 1.0));
}
