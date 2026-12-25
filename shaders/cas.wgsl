// Contrast Adaptive Sharpening (AMD CAS, Flax) — фаза 3.
// Между композитом и выводом; strength 0 = passthrough.
// Вход (intermediate/smaa_output) и выход (sharpened) — ldr-таргеты с
// РУЧНЫМ sRGB-энкодом: декодируем после сэмпла, кодируем перед записью
// (раньше это делал аппаратный sRGB-view).

#import "common.wgsl"
#import "display_restore.wgsl"

@group(1) @binding(0) var src: texture_2d<f32>;
@group(1) @binding(1) var src_sampler: sampler;

// Сэмпл входа: srgb_decode ручного энкода → линейное пространство CAS.
fn cas_load(uv: vec2f) -> vec3f {
    return srgb_decode(textureSampleLevel(src, src_sampler, uv, 0).rgb);
}

@fragment
fn fs_cas(in: VsOut) -> @location(0) vec4f {
    // The authored filter runs on display pixels in fs_blit / fs_rcas, never twice.
    if restore_explicit() {
        return textureLoad(src, vec2i(in.pos.xy), 0);
    }
    let strength = clamp(frame.post.x, 0.0, 1.0);
    let c = cas_load(in.uv);

    if (strength < 0.01) {
        return vec4f(srgb_encode(c), 1.0);
    }

    let texel = vec2f(1.0) / vec2f(textureDimensions(src));
    let a = cas_load(in.uv + vec2f(-texel.x, 0.0));
    let b = cas_load(in.uv + vec2f(texel.x, 0.0));
    let d = cas_load(in.uv + vec2f(0.0, -texel.y));
    let e = cas_load(in.uv + vec2f(0.0, texel.y));

    let mn = min(c, min(min(a, b), min(d, e)));
    let mx = max(c, max(max(a, b), max(d, e)));

    // Радиус резкости: ограничиваем локальным контрастом (AMD CAS).
    let range = max(vec3f(1e-5), mx - mn);
    let amp = clamp(min(mn / range, (1.0 - mx) / range), vec3f(0.0), vec3f(1.0));
    let w = -strength * amp; // отрицательный вес центрального сэмпла

    // Нормировка AMD: сумма весов (1 центр + 4 соседа × w·0.125) = 1 + 0.5w,
    // поэтому на плоских областях (все сэмплы равны) sharp = c.
    let sharp = (c + (a + b + d + e) * (w * 0.125)) / (1.0 + w * 0.5);
    return vec4f(srgb_encode(clamp(sharp, vec3f(0.0), vec3f(1.0))), 1.0);
}
