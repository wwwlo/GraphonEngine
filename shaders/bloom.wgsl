// Bloom (пост-стек Beautify): пирамида из 5 даунсемплов с bright-pass и
// прогрессивный tent-апсемпл с ре-аддом слоёв. Пары стадий bloom_down /
// bloom_up; источник — выход TAA (после shader_post), адд — в composite
// до тонмапа (mode 0). Интенсивность 0 → стадии пропускаются, композит
// читает нулевую up0 (×0 = нет вклада).

#import "common.wgsl"

@group(1) @binding(0) var src: texture_2d<f32>;
// Только апсемпл: слой размера РЕЗУЛЬТАТА (up_i = tent(smaller) + same_i).
@group(1) @binding(1) var add: texture_2d<f32>;
@group(1) @binding(2) var lin: sampler;

// Мягкое колено порога (Unity URP): ниже threshold вклад гасится плавно.
fn prefilter(c: vec3f) -> vec3f {
    let br = max(c.r, max(c.g, c.b));
    let threshold = post.bloom.x;
    let knee = post.bloom.y * threshold + 1e-4;
    var soft = clamp(br - threshold + knee, 0.0, 2.0 * knee);
    soft = soft * soft / (4.0 * knee);
    let w = max(soft, br - threshold) / max(br, 1e-4);
    return c * w;
}

// 3×3 tent (веса (1,2,1)⊗(1,2,1)/16): даунсемпл уровней 1+ и апсемпл.
fn tent3x3(uv: vec2f, spread: f32) -> vec3f {
    let o = spread / vec2f(textureDimensions(src));
    var sum = vec3f(0.0);
    var wsum = 0.0;
    for (var dy = -1; dy <= 1; dy++) {
        for (var dx = -1; dx <= 1; dx++) {
            let w = f32(2 - abs(dx)) * f32(2 - abs(dy));
            sum += textureSampleLevel(src, lin, uv + vec2f(f32(dx), f32(dy)) * o, 0.0).rgb * w;
            wsum += w;
        }
    }
    return sum / wsum;
}

@fragment
fn fs_bloom_down0(in: VsOut) -> @location(0) vec4f {
    // Первый уровень: bright-pass до фильтра — светятся только HDR>порог.
    // Пирамида — усилитель испорченных пикселей: один NaN/Inf с билинейным
    // tent на каждом уровне растёт в чёрный блок всего экрана (проверено на
    // морф-смоуке: 528 NaN-пикселей → прямоугольники на полэкрана), поэтому
    // вход санитизируется.
    let c = prefilter(tent3x3(in.uv, post.bloom.w));
    return vec4f(select(c, vec3f(0.0), any(!(abs(c) < vec3f(1.0e30)))), 1.0);
}

@fragment
fn fs_bloom_down(in: VsOut) -> @location(0) vec4f {
    return vec4f(tent3x3(in.uv, post.bloom.w), 1.0);
}

@fragment
fn fs_bloom_up(in: VsOut) -> @location(0) vec4f {
    // Прогрессивный апсемпл: более широкий слой + свой слой этого размера.
    let up = tent3x3(in.uv, post.bloom.w);
    let same = textureSampleLevel(add, lin, in.uv, 0.0).rgb;
    return vec4f(up + same, 1.0);
}
