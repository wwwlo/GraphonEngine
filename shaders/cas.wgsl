// Contrast Adaptive Sharpening (AMD CAS, Flax) — фаза 3.
// Между композитом и выводом; strength 0 = passthrough.

#import "common.wgsl"

@group(1) @binding(0) var src: texture_2d<f32>;
@group(1) @binding(1) var src_sampler: sampler;

// Сопротивление пикселя: min/max окрестности → вес резкости (AMD CAS).
@fragment
fn fs_cas(in: VsOut) -> @location(0) vec4f {
    let strength = clamp(frame.post.x, 0.0, 1.0);
    let c = textureSampleLevel(src, src_sampler, in.uv, 0).rgb;

    if (strength < 0.01) {
        return vec4f(c, 1.0);
    }

    let texel = vec2f(1.0) / vec2f(textureDimensions(src));
    let a = textureSampleLevel(src, src_sampler, in.uv + vec2f(-texel.x, 0.0), 0).rgb;
    let b = textureSampleLevel(src, src_sampler, in.uv + vec2f(texel.x, 0.0), 0).rgb;
    let d = textureSampleLevel(src, src_sampler, in.uv + vec2f(0.0, -texel.y), 0).rgb;
    let e = textureSampleLevel(src, src_sampler, in.uv + vec2f(0.0, texel.y), 0).rgb;

    let mn = min(c, min(min(a, b), min(d, e)));
    let mx = max(c, max(max(a, b), max(d, e)));

    // Радиус резкости: ограничиваем локальным контрастом (AMD CAS).
    let range = max(vec3f(1e-5), mx - mn);
    let amp = clamp(min(mn / range, (1.0 - mx) / range), vec3f(0.0), vec3f(1.0));
    let w = -strength * amp; // отрицательный вес центрального сэмпла

    // Нормировка AMD: сумма весов (1 центр + 4 соседа × w·0.125) = 1 + 0.5w,
    // поэтому на плоских областях (все сэмплы равны) sharp = c.
    let sharp = (c + (a + b + d + e) * (w * 0.125)) / (1.0 + w * 0.5);
    return vec4f(clamp(sharp, vec3f(0.0), vec3f(1.0)), 1.0);
}
