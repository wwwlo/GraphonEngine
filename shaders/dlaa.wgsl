// DLAA — Directionally Localized Anti-Aliasing (Dmitry Andreev, LucasArts,
// GDC 2011; порт из GShade DLAA.fx — BlueSkyDefender / Marot Satil,
// CC BY 3.0). Сплавленный 2-пассовый вариант GShade (не 3-пассовый
// Mikkelsen), встаёт между post_composite и cas_sharpen:
//   fs_dlaa_edge — префильтр: RGB = цвет в гамме (точный srgb_encode от
//     линейного чтения intermediate), A = сила края (Laplacian креста;
//     RGBA8-хранилище клампит альфу, на этом держится saturate(2a−1) в fuse).
//   fs_dlaa_fuse — короткое ребро (5 тапов креста) + длинное (билинейные
//     тапы ±1/±3.5/±5.5/±7.5 текселя по каждой оси) + направленный бленд
//     в маске; пишет обратно в intermediate.
// Отличия от оригинала:
//   • 4 тапа маски из raw backbuffer заменены тапами rt.dlaa (RGB там
//     идентичен с точностью до 8-битной квантизации) — пасс fuse
//     одно-входовой, пишет в intermediate напрямую, без readback-блита;
//   • luma полный (1/3,1/3,1/3); в GShade LI() — зелёный канал ×0.999;
//   • HLSL saturate(num/den) при den=0: +inf→1, −inf/NaN→0; в WGSL clamp
//     на NaN/inf ненадёжен — деление под гардом (sat_div);
//   • выходной альфа = 1.0 (в оригинале наружу протекает сила края);
//   • знак post.dlaa.x < 0 — debug-режим: жёлтая маска сработавших рёбер.

#import "common.wgsl"

@group(1) @binding(0) var src: texture_2d<f32>;
@group(1) @binding(1) var src_sampler: sampler;

/// Сэмпл intermediate: ldr-таргет с РУЧНЫМ sRGB-энкодом — декод в линейный
/// (паритет прежнего аппаратного sRGB-view).
fn dlaa_load(uv: vec2f) -> vec3f {
    return srgb_decode(textureSampleLevel(src, src_sampler, uv, 0).rgb);
}

/// GShade LI(): luma для метрик рёбер.
fn li(v: vec3f) -> f32 {
    return dot(v, vec3f(1.0 / 3.0));
}

/// HLSL saturate(num/den) при den≈0: по знаку числителя 1/0 (inf/NaN → 1/0).
fn sat_div(num: f32, den: f32) -> f32 {
    if (abs(den) < 1e-8) {
        return select(0.0, 1.0, num > 0.0);
    }
    return clamp(num / den, 0.0, 1.0);
}

@fragment
fn fs_dlaa_edge(in: VsOut) -> @location(0) vec4f {
    let px = vec2f(1.0) / vec2f(textureDimensions(src));
    let c = dlaa_load(in.uv);
    let l = dlaa_load(in.uv + vec2f(-px.x, 0.0));
    let r = dlaa_load(in.uv + vec2f(px.x, 0.0));
    let u = dlaa_load(in.uv + vec2f(0.0, -px.y));
    let d = dlaa_load(in.uv + vec2f(0.0, px.y));
    // Префильтр GShade: Laplacian креста × 4 в альфу.
    let edges = 4.0 * abs((l + r + u + d) - 4.0 * c);
    // Точный sRGB-энкод (не sqrt-аппроксимация): вся математика fuse — в
    // гамма-пространстве, как в GShade на бэкбуфере, и fuse пишет результат
    // в intermediate без повторного энкода — плоские области тогда бит-в-бит
    // (раньше точность держалась на паре sqrt/x², порученной аппаратному
    // sRGB-view записи; после перехода на ручной EOTF (b2e258a) fuse
    // писал encode поверх гамма-результата и весь кадр вспыхивал).
    return vec4f(srgb_encode(max(c, vec3f(0.0))), clamp(li(edges), 0.0, 1.0));
}

@fragment
fn fs_dlaa_fuse(in: VsOut) -> @location(0) vec4f {
    let px = vec2f(1.0) / vec2f(textureDimensions(src));
    let lambda = post.dlaa.y;    // GShade #define lambda 3.0
    let epsilon = post.dlaa.z;   // GShade #define epsilon 0.1
    let threshold = post.dlaa.w; // GShade Mask: longEdge > 0.2

    // 5 тапов креста (GShade SLP): RGB = гамма-цвет, A = сила края.
    let center = textureSampleLevel(src, src_sampler, in.uv, 0);
    let left   = textureSampleLevel(src, src_sampler, in.uv + vec2f(-px.x, 0.0), 0);
    let right  = textureSampleLevel(src, src_sampler, in.uv + vec2f(px.x, 0.0), 0);
    let up     = textureSampleLevel(src, src_sampler, in.uv + vec2f(0.0, -px.y), 0);
    let down   = textureSampleLevel(src, src_sampler, in.uv + vec2f(0.0, px.y), 0);

    // Короткое ребро (GShade Out 4a). Перекрёстные связи сохранены из
    // оригинала НЕ СЛУЧАЙНО: satV гейтит blurredH, satH — blurredV (×0.5).
    let comb_h = 2.0 * (left + right);
    let comb_v = 2.0 * (up + down);
    let diff_h = abs(comb_h - 4.0 * center) / 4.0;
    let diff_v = abs(comb_v - 4.0 * center) / 4.0;
    let blur_h = (comb_h + 2.0 * center) / 6.0;
    let blur_v = (comb_v + 2.0 * center) / 6.0;
    let lum_h = li(diff_h.rgb);
    let lum_v = li(diff_v.rgb);
    let lum_hb = li(blur_h.rgb);
    let lum_vb = li(blur_v.rgb);
    let sat_h = sat_div(lambda * lum_h - epsilon, lum_vb);
    let sat_v = sat_div(lambda * lum_v - epsilon, lum_hb);
    var dlaa = mix(center.rgb, blur_h.rgb, sat_v);
    dlaa = mix(dlaa, blur_v.rgb, sat_h * 0.5);

    // Длинное ребро: билинейные тапы ±3.5/±5.5/±7.5 текселя (±1 — крест
    // выше); сила — из альфы префильтра: saturate(2a−1) = верхняя половина.
    let hn_a = textureSampleLevel(src, src_sampler, in.uv + vec2f(-3.5 * px.x, 0.0), 0);
    let hn_b = textureSampleLevel(src, src_sampler, in.uv + vec2f(-5.5 * px.x, 0.0), 0);
    let hn_c = textureSampleLevel(src, src_sampler, in.uv + vec2f(-7.5 * px.x, 0.0), 0);
    let hp_a = textureSampleLevel(src, src_sampler, in.uv + vec2f(3.5 * px.x, 0.0), 0);
    let hp_b = textureSampleLevel(src, src_sampler, in.uv + vec2f(5.5 * px.x, 0.0), 0);
    let hp_c = textureSampleLevel(src, src_sampler, in.uv + vec2f(7.5 * px.x, 0.0), 0);
    let vn_a = textureSampleLevel(src, src_sampler, in.uv + vec2f(0.0, -3.5 * px.y), 0);
    let vn_b = textureSampleLevel(src, src_sampler, in.uv + vec2f(0.0, -5.5 * px.y), 0);
    let vn_c = textureSampleLevel(src, src_sampler, in.uv + vec2f(0.0, -7.5 * px.y), 0);
    let vp_a = textureSampleLevel(src, src_sampler, in.uv + vec2f(0.0, 3.5 * px.y), 0);
    let vp_b = textureSampleLevel(src, src_sampler, in.uv + vec2f(0.0, 5.5 * px.y), 0);
    let vp_c = textureSampleLevel(src, src_sampler, in.uv + vec2f(0.0, 7.5 * px.y), 0);
    let avg_h = (left + hn_a + hn_b + hn_c + right + hp_a + hp_b + hp_c) / 8.0;
    let avg_v = (up + vn_a + vn_b + vn_c + down + vp_a + vp_b + vp_c) / 8.0;
    let ea_h = clamp(avg_h.a * 2.0 - 1.0, 0.0, 1.0);
    let ea_v = clamp(avg_v.a * 2.0 - 1.0, 0.0, 1.0);
    let long_edge = abs(ea_h - ea_v) + abs(lum_h + lum_v);
    let mask = long_edge > threshold;

    // Направленный бленд в маске («защита текста» в оригинале): проекция
    // luma 8-тексельного среднего на отрезок соседей. Тапы ±1 — уже
    // снятый крест (замена LP-тапов, см. шапку); формы blurDown/Right
    // свёрнуты алгебраически: 1 + (LB−c)/(c−d) = (LB−d)/(c−d).
    let c_li = li(center.rgb);
    let l_li = li(left.rgb);
    let r_li = li(right.rgb);
    let u_li = li(up.rgb);
    let d_li = li(down.rgb);
    let lb_h = li(avg_h.rgb);
    let lb_v = li(avg_v.rgb);
    var udlr = vec4f(
        sat_div(lb_v - l_li, c_li - l_li), // x = blurLeft
        sat_div(lb_v - r_li, c_li - r_li), // y = blurRight
        sat_div(lb_h - u_li, c_li - u_li), // z = blurUp
        sat_div(lb_h - d_li, c_li - d_li), // w = blurDown
    );
    if (all(udlr == vec4f(0.0))) {
        udlr = vec4f(1.0);
    }
    var v = mix(left.rgb, center.rgb, udlr.x);
    v = mix(right.rgb, v, udlr.y);
    var h = mix(up.rgb, center.rgb, udlr.z);
    h = mix(down.rgb, h, udlr.w);
    // Финал — перекрёстно, как в оригинале: V (соседи по горизонтали)
    // гейтится EAV, H — EAH.
    dlaa = mix(dlaa, v, ea_v);
    dlaa = mix(dlaa, h, ea_h);

    // Сила: |x| — фейд против центра; x < 0 — debug-маска жёлтым.
    let strength = clamp(abs(post.dlaa.x), 0.0, 1.0);
    dlaa = mix(center.rgb, dlaa, strength);
    // Результат математики fuse — УЖЕ гамма-цвет (вход — гамма-значения
    // rt.dlaa), а intermediate хранит гамма-значения (писатели цепочки
    // кодируют линейный в sRGB). Пишем как есть: srgb_encode здесь был бы
    // повторным энкодом — весь кадр менял бы гамму (encode(sRGB) ≠ sRGB).
    let rgb = select(dlaa, vec3f(1.0, 1.0, 0.0), post.dlaa.x < 0.0 && mask);
    return vec4f(clamp(rgb, vec3f(0.0), vec3f(1.0)), 1.0);
}
