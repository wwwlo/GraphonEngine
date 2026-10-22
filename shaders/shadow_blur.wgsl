// Пространственный blur поля видимости теней (shadow_vis): гасит шум
// PCSS-марча до накопления (сепарабельный H/V, пассы внутри стадии
// shadow_taa). Радиус в пикселях — frame.shadow_params.w (0 = выкл, пассы
// не кодируются). Без edge-stops: shortcut: тень подтекает через силуэты
// при радиусе > ~6 px, апгрейд — à-trous edge-stops по глубине
// (референс cs_filter_atrous в pathtrace.wgsl).

#import "common.wgsl"

@group(1) @binding(0) var src: texture_2d<f32>;
@group(1) @binding(1) var linear_sampler: sampler;

// 5 тапов с шагом r/2 и треугольными весами (1,4,6,4,1)/16 — гаусс-подобное
// ядро радиуса r пикселей по направлению dir.
fn blur_dir(uv: vec2f, dir: vec2f) -> f32 {
    let dims = vec2f(textureDimensions(src));
    let texel = 1.0 / dims;
    let r = max(frame.shadow_params.w, 1.0);
    var sum = textureSampleLevel(src, linear_sampler, uv, 0.0).r * 6.0;
    sum += (textureSampleLevel(src, linear_sampler, uv + dir * texel * r * 0.5, 0.0).r
        + textureSampleLevel(src, linear_sampler, uv - dir * texel * r * 0.5, 0.0).r) * 4.0;
    sum += textureSampleLevel(src, linear_sampler, uv + dir * texel * r, 0.0).r
        + textureSampleLevel(src, linear_sampler, uv - dir * texel * r, 0.0).r;
    return sum / 16.0;
}

@fragment
fn fs_blur_h(in: VsOut) -> @location(0) f32 {
    return blur_dir(in.uv, vec2f(1.0, 0.0));
}

@fragment
fn fs_blur_v(in: VsOut) -> @location(0) f32 {
    return blur_dir(in.uv, vec2f(0.0, 1.0));
}
