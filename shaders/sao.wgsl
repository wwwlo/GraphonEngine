// SAO (Scalable Ambient Obscurance) — порт техники AO_SAO из GShade
// SSAO.fx (оригинал — McGuire «Scalable AO», 2012). Независимый второй AO
// поверх GTAO: light-пасс умножает ambient на min(gtao, sao). Нормали из
// производных view-позиции (порт cross(ddy, ddx)), спиральные тапы по
// камеро-диску, edge-aware сепарабельный блюр с ключом края в альфе
// (глубина — вариант «old» GShade; нормальный ключ — апгрейд позже).

#import "common.wgsl"

// Число тапов (GShade iSAOSamples=18; 12 — баланс цена/качество на full-res).
const SAO_SAMPLES: u32 = 12u;
// Полных оборотов спирали: ROTATIONS[11] = 5 из таблицы GetSAO_TapLocation
// (индекс = SAO_SAMPLES−1; при смене SAO_SAMPLES взять ROTATIONS[N−1]).
const SAO_SPIRAL_TURNS: f32 = 5.0;
const SAO_TAU: f32 = 6.2831853;
// Сепарабельный блюр: полушагов по оси (GShade AO_BLUR_STEPS) и порог
// различия ключа края (AO_SHARPNESS; множитель 1000 — из весов GShade).
const SAO_BLUR_STEPS: i32 = 11;
const SAO_SHARPNESS: f32 = 0.7;
// Сдвиг AO в чёрный (GShade fSAOClamp=2.5): mix(1, A, 2.5) экстрополирует
// за A — «выше значение темнее».
const SAO_CLAMP: f32 = 2.5;

@group(1) @binding(0) var g_depth: texture_depth_2d;
@group(1) @binding(1) var lin: sampler; // билинейный — блюр
@group(1) @binding(2) var ao_in: texture_2d<f32>; // вход блюра (прошлый пасс)

// View-позиция пикселя с заглушкой неба: глубина ≥ 0.9999 ломает
// реконструкцию (точка улетает на far) — соседи с небом берут глубину
// центра (плоская нормаль, тап в небо не даёт окклюзии).
fn sample_view(uv: vec2f, dims: vec2f, fallback: f32) -> vec3f {
    let pix = clamp(vec2i(uv * dims), vec2i(0), vec2i(dims) - vec2i(1));
    let d = textureLoad(g_depth, pix, 0);
    return view_pos(uv, select(d, fallback, d >= 0.9999));
}

@fragment
fn fs_sao(in: VsOut) -> @location(0) vec4f {
    let dims = vec2f(textureDimensions(g_depth));
    let pix = vec2i(in.uv * dims);
    let depth = textureLoad(g_depth, pix, 0);
    // Небо/выключено: AO = 1, альфа = ключ края (глубина) — как GShade
    // (ветка depth > AO_FADE_END); disabled-случай гейтит ещё и стейдж.
    if (depth >= 0.9999 || frame.sao.x < 0.5) {
        return vec4f(1.0, 1.0, 1.0, depth);
    }

    let C = view_pos(in.uv, depth);
    let px = 1.0 / dims;
    // Нормаль из производных view-позиции: cross(ddy, ddx) — порядок как в
    // GShade; в конвенции движка (−Z вперёд) cross(ddx, ddy) даёт нормаль
    // ОТ камеры (vn ≤ 0 гасит всю окклюзию).
    let dx = normalize(sample_view(in.uv + vec2f(px.x, 0.0), dims, depth) - C);
    let dy = normalize(sample_view(in.uv + vec2f(0.0, px.y), dims, depth) - C);
    let n = normalize(cross(dy, dx));

    let radius = frame.sao.y;
    let radius2 = radius * radius;
    let bias = frame.sao.z;

    // Стабильный поворот спирали на пиксель (порт frac(sin…)·10 GShade).
    let spin = fract(sin(dot(in.uv, vec2f(12.9898, 78.233))) * 43758.5453) * 10.0;

    var sum = 0.0;
    for (var i = 0u; i < SAO_SAMPLES; i = i + 1u) {
        // Тап GetSAO_TapLocation: альфа = радиальная доля диска,
        // угол = спираль (SAO_SPIRAL_TURNS оборотов) + поворот пикселя.
        let alpha = (f32(i) + 0.5) / f32(SAO_SAMPLES);
        let angle = alpha * (SAO_SPIRAL_TURNS * SAO_TAU) + spin;
        let dir = vec2f(cos(angle), sin(angle));
        // Тап на камеро-диске (view XY, порт ssDiskRadius = R/z через
        // честную проекцию project_to_uv); глубину окклюдера берём в
        // спроецированной точке — тап в небо окклюзии не даёт.
        let P = C + vec3f(dir * (alpha * radius), 0.0);
        let Q = sample_view(project_to_uv(P), dims, depth);
        let v = Q - C;
        let vv = max(dot(v, v), 1e-8);
        // Фоллофф Alchemy f = 1 − vv/r²; окклюзия тапа = f·(n·v̂ − bias)
        // (GShade: (vn − bias)·rsqrt(vv) — bias у них делится на |v|,
        // здесь классика McGuire: сдвиг по косинусу).
        let f = max(1.0 - vv / radius2, 0.0);
        sum += f * max(dot(v, n) * inverseSqrt(vv) - bias, 0.0);
    }

    // Кривая PS_AO_SAO: A = (1 − √(occ·3/N))^I, тонировка
    // (pow(A,0.2)+1.2·A⁴)/2.2, экстраполяция SAO_CLAMP в чёрный.
    var A = pow(clamp(1.0 - sqrt(sum * (3.0 / f32(SAO_SAMPLES))), 0.0, 1.0), frame.sao.w);
    A = (pow(A, 0.2) + 1.2 * A * A * A * A) / 2.2;
    let ao = clamp(mix(1.0, A, SAO_CLAMP), 0.0, 1.0);
    return vec4f(ao, ao, ao, depth);
}

// Сепарабельный блюр (порт PS_AO_AOBlurV/H): треугольные веса
// STEPS−|r|, вес гасится разницей ключа края (альфа) — блюр не лезет
// через силуэты. Ключ центра пишется в альфу результата.
fn blur_pass(uv: vec2f, axis: vec2f) -> vec4f {
    let base = textureSampleLevel(ao_in, lin, uv, 0.0);
    let step = axis / vec2f(textureDimensions(ao_in));
    var sum = 0.0;
    var total = 0.0;
    for (var r = -SAO_BLUR_STEPS; r <= SAO_BLUR_STEPS; r = r + 1) {
        let temp = textureSampleLevel(ao_in, lin, uv + step * f32(r), 0.0);
        var weight = f32(SAO_BLUR_STEPS - abs(r));
        weight *= clamp(1.0 - (1000.0 * SAO_SHARPNESS) * abs(temp.w - base.w), 0.0, 1.0);
        sum += temp.x * weight;
        total += weight;
    }
    return vec4f(sum / (total + 0.0001), 0.0, 0.0, base.w);
}

@fragment
fn fs_blur_v(in: VsOut) -> @location(0) vec4f {
    return blur_pass(in.uv, vec2f(0.0, 1.0));
}

@fragment
fn fs_blur_h(in: VsOut) -> @location(0) vec4f {
    return blur_pass(in.uv, vec2f(1.0, 0.0));
}
