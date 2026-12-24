// SMAA 1x — Subpixel Morphological Anti-Aliasing (Jiménez, Echevarría, Masia,
// Fernández & Dąbrowski, 2012; порт оригинального SMAA.h v2.8 — Jorge
// Jiménez et al., MIT, https://github.com/iryoku/smaa). Три прохода между
// dlaa_fuse и cas_sharpen:
//   fs_smaa_edge    — luma edge detection (Rec.709 luma, local contrast
//                     adaptation ×2.0) → rt.smaa_edges (RG = флаги рёбер);
//   fs_smaa_weights — поиск концов рёбер (search LUT 66×33, point) + площади
//                     (area LUT 160×560, bilinear; диагонали — правая половина
//                     текстуры) + детект углов → rt.smaa_weights;
//   fs_smaa_blend   — neighborhood blending (линейные веса соседей) →
//                     rt.smaa_output (manual sRGB encoding, like rt.intermediate).
// Отличия от оригинала:
//   • luma edge detection вместо color (паритет DLAA/дешевле; оригинал тоже
//     её предлагает, SMAALumaEdgeDetectionPS);
//   • subsample-индексы 1x = 0 → смещения по subtex area-LUT опущены;
//   Search uses the shipped v2.8 66x33 LUT (point sampled, integer lengths 0/1/2).
//
//     предел поиска offset2 — в UV-размере пикселя (viewport.zwzw): в
//     three.js resolution = 1/size, у нас .xxyy дал бы пиксели и while-поиск
//     ушёл бы в ~32·W² итераций (GPU-TDR, surface status: Timeout);
//   Intermediate stores display-space sRGB in an unorm target. Edge detection
//   reads it directly. Neighborhood decoding precedes fractional interpolation,
//   and encoding happens once, including RGB10A2 (no sRGB view format).
//
//   • MAX_SEARCH_STEPS 32 / DIAG 16 / порог 0.05 — пресет Ultra; порог и
//     corner rounding (0..100, дефолт 25) — из post.smaa;
//   • знак post.smaa.x < 0 — debug-визуализация весов (паритет DLAA);
//   • discard нетронут: fullscreen-проход идёт с CLEAR_BLACK, сброшенный
//     пиксель остаётся чёрным = «нет рёбер».

#import "common.wgsl"

const SMAA_MAX_SEARCH_STEPS: i32 = 32;      // пресет Ultra
const SMAA_MAX_SEARCH_STEPS_DIAG: i32 = 16; // пресет Ultra
const SMAA_AREATEX_MAX_DISTANCE: f32 = 16.0;
const SMAA_AREATEX_MAX_DISTANCE_DIAG: f32 = 20.0;
const SMAA_AREATEX_PIXEL_SIZE: vec2f = vec2f(1.0 / 160.0, 1.0 / 560.0);
const SMAA_AREATEX_SUBTEX_SIZE: f32 = 1.0 / 7.0;
const SMAA_LOCAL_CONTRAST_ADAPTATION: f32 = 2.0;
// 0.8281 = 212/256: порог «есть ли продолжение рёбра» при 8-битном хранении.
const SMAA_EDGE_CONTINUE: f32 = 0.8281;

// === Edge detection (переиспользует bgl_dlaa: b0 color, b1 sampler) =========

@group(1) @binding(0) var color_tex: texture_2d<f32>;
@group(1) @binding(1) var color_sampler: sampler;

fn smaa_luma(c: vec3f) -> f32 {
    return dot(c, vec3f(0.2126, 0.7152, 0.0722));
}

@fragment
fn fs_smaa_edge(in: VsOut) -> @location(0) vec4f {
    let px = frame.viewport.zw;
    let threshold = abs(post.smaa.x);
    // Оффсеты SMAAEdgeDetectionVS (v вниз, как в HLSL-оригинале).
    let offset0 = in.uv.xyxy + px.xyxy * vec4f(-1.0, 0.0, 0.0, -1.0);
    let offset1 = in.uv.xyxy + px.xyxy * vec4f(1.0, 0.0, 0.0, 1.0);
    let offset2 = in.uv.xyxy + px.xyxy * vec4f(-2.0, 0.0, 0.0, -2.0);

    // Luma detection uses the already encoded display-space values.
    let l = smaa_luma(textureSampleLevel(color_tex, color_sampler, in.uv, 0.0).rgb);
    let l_left = smaa_luma(textureSampleLevel(color_tex, color_sampler, offset0.xy, 0.0).rgb);
    let l_top = smaa_luma(textureSampleLevel(color_tex, color_sampler, offset0.zw, 0.0).rgb);

    let delta_left_top = abs(l - vec2f(l_left, l_top));
    var edges = step(vec2f(threshold), delta_left_top);
    if dot(edges, vec2f(1.0)) == 0.0 {
        discard;
    }

    let l_right = smaa_luma(textureSampleLevel(color_tex, color_sampler, offset1.xy, 0.0).rgb);
    let l_bottom = smaa_luma(textureSampleLevel(color_tex, color_sampler, offset1.zw, 0.0).rgb);
    let delta_right_bottom = abs(l - vec2f(l_right, l_bottom));
    var max_delta = max(delta_left_top, delta_right_bottom);

    let l_leftleft = smaa_luma(textureSampleLevel(color_tex, color_sampler, offset2.xy, 0.0).rgb);
    let l_toptop = smaa_luma(textureSampleLevel(color_tex, color_sampler, offset2.zw, 0.0).rgb);
    let delta_leftleft_toptop = abs(vec2f(l_left, l_top) - vec2f(l_leftleft, l_toptop));
    max_delta = max(max_delta, delta_leftleft_toptop);
    let final_delta = max(max_delta.x, max_delta.y);

    // Local contrast adaptation: режем рёбра на низкоконтрастном фоне.
    edges *= step(vec2f(final_delta), SMAA_LOCAL_CONTRAST_ADAPTATION * delta_left_top);
    return vec4f(edges, 0.0, 0.0);
}

// === Blending weight calculation ============================================
// b0 edges, b1 area LUT, b2 search LUT, b3 linear sampler, b4 nearest sampler.

@group(1) @binding(0) var edges_tex: texture_2d<f32>;
@group(1) @binding(1) var area_tex: texture_2d<f32>;
@group(1) @binding(2) var search_tex: texture_2d<f32>;
@group(1) @binding(3) var linear_sampler: sampler;
@group(1) @binding(4) var nearest_sampler: sampler;

fn smaa_sample_edges(uv: vec2f) -> vec2f {
    return textureSampleLevel(edges_tex, linear_sampler, uv, 0.0).rg;
}

fn smaa_sample_edges_at(uv: vec2f, off: vec2i) -> vec2f {
    return textureSampleLevel(edges_tex, linear_sampler, uv + vec2f(off) * frame.viewport.zw, 0.0).rg;
}

// Unpacked v2.8 LUT: return the integer last-step length (0, 1, or 2).
fn smaa_search_length(e: vec2f, bias: f32, scale: f32) -> f32 {
    var t = e;
    t.x = bias + t.x * scale;
    return round(255.0 * textureSampleLevel(search_tex, nearest_sampler, t, 0.0).r);
}

fn smaa_search_x_left(texcoord: vec2f, end: f32) -> f32 {
    var e = vec2f(0.0, 1.0);
    var tc = texcoord;
    for (var i = 0i; i < SMAA_MAX_SEARCH_STEPS; i = i + 1) {
        if !(tc.x > end && e.y > SMAA_EDGE_CONTINUE && e.x == 0.0) {
            break;
        }
        e = smaa_sample_edges(tc);
        tc.x -= 2.0 * frame.viewport.z;
    }
    let off = 3.25 - smaa_search_length(e, 0.0, 0.5);
    return tc.x + frame.viewport.z * off;
}

fn smaa_search_x_right(texcoord: vec2f, end: f32) -> f32 {
    var e = vec2f(0.0, 1.0);
    var tc = texcoord;
    for (var i = 0i; i < SMAA_MAX_SEARCH_STEPS; i = i + 1) {
        if !(tc.x < end && e.y > SMAA_EDGE_CONTINUE && e.x == 0.0) {
            break;
        }
        e = smaa_sample_edges(tc);
        tc.x += 2.0 * frame.viewport.z;
    }
    let off = 3.25 - smaa_search_length(e, 0.5, 0.5);
    return tc.x - frame.viewport.z * off;
}

fn smaa_search_y_up(texcoord: vec2f, end: f32) -> f32 {
    var e = vec2f(1.0, 0.0);
    var tc = texcoord;
    for (var i = 0i; i < SMAA_MAX_SEARCH_STEPS; i = i + 1) {
        if !(tc.y > end && e.x > SMAA_EDGE_CONTINUE && e.y == 0.0) {
            break;
        }
        e = smaa_sample_edges(tc);
        tc.y -= 2.0 * frame.viewport.w;
    }
    let off = 3.25 - smaa_search_length(e.yx, 0.0, 0.5);
    return tc.y + frame.viewport.w * off;
}

fn smaa_search_y_down(texcoord: vec2f, end: f32) -> f32 {
    var e = vec2f(1.0, 0.0);
    var tc = texcoord;
    for (var i = 0i; i < SMAA_MAX_SEARCH_STEPS; i = i + 1) {
        if !(tc.y < end && e.x > SMAA_EDGE_CONTINUE && e.y == 0.0) {
            break;
        }
        e = smaa_sample_edges(tc);
        tc.y += 2.0 * frame.viewport.w;
    }
    let off = 3.25 - smaa_search_length(e.yx, 0.5, 0.5);
    return tc.y - frame.viewport.w * off;
}

/// Площади для горизонтального/вертикального паттерна (e1/e2 — crossing edges).
fn smaa_area(dist: vec2f, e1: f32, e2: f32) -> vec2f {
    // Округление защищает от ошибок билинейной фильтрации.
    var t = SMAA_AREATEX_MAX_DISTANCE * round(4.0 * vec2f(e1, e2)) + dist;
    t = SMAA_AREATEX_PIXEL_SIZE * t + 0.5 * SMAA_AREATEX_PIXEL_SIZE;
    return textureSampleLevel(area_tex, linear_sampler, t, 0.0).rg;
}

/// Площади для диагонального паттерна (правая половина area LUT).
fn smaa_area_diag(dist: vec2f, e: vec2f) -> vec2f {
    var t = SMAA_AREATEX_MAX_DISTANCE_DIAG * e + dist;
    t = SMAA_AREATEX_PIXEL_SIZE * t + 0.5 * SMAA_AREATEX_PIXEL_SIZE;
    t.x += 0.5;
    return textureSampleLevel(area_tex, linear_sampler, t, 0.0).rg;
}

// Original v2.8 diagonal pattern geometry. Both shipped LUTs are
// byte-identical to that release. Direct crossing-edge reads avoid the newer
// version's packed bilinear access and channel swizzle contract.
fn smaa_search_diag(uv: vec2f, dir: vec2f, shifted: bool, extend_end: bool) -> f32 {
    let px = frame.viewport.zw;
    var p = uv + dir * px;
    var e = vec2f(0.0);
    var i = 0i;
    for (; i < SMAA_MAX_SEARCH_STEPS_DIAG; i = i + 1) {
        e = smaa_sample_edges(p);
        if shifted { e.x = smaa_sample_edges_at(p, vec2i(1, 0)).x; }
        if e.x + e.y < 1.9 { break; }
        p += dir * px;
    }
    return f32(i) + select(0.0, 1.0, extend_end && e.y > 0.9);
}

fn smaa_diag_weights(uv: vec2f, e: vec2f) -> vec2f {
    var w = vec2f(0.0);
    let px = frame.viewport.zw;
    let end_limit = vec2f(f32(SMAA_MAX_SEARCH_STEPS_DIAG - 1));
    // Slash: north + west edge in the same texel.
    var d = vec2f(0.0);
    if e.x > 0.0 { d.x = smaa_search_diag(uv, vec2f(-1.0, 1.0), false, true); }
    d.y = smaa_search_diag(uv, vec2f(1.0, -1.0), false, false);
    if d.x + d.y > 2.0 {
        let a = uv + vec2f(-d.x, d.x) * px;
        let b = uv + vec2f(d.y, -d.y) * px;
        let left = 2.0 * smaa_sample_edges_at(a, vec2i(-1, 0)).y + smaa_sample_edges(a).x;
        let right = 2.0 * smaa_sample_edges_at(b, vec2i(1, 0)).y + smaa_sample_edges_at(b, vec2i(1, -1)).x;
        w += smaa_area_diag(d, vec2f(left, right) * step(d, end_limit));
    }
    // Backslash: west edge is in the neighboring texel.
    d = vec2f(smaa_search_diag(uv, vec2f(-1.0, -1.0), true, false), 0.0);
    if smaa_sample_edges_at(uv, vec2i(1, 0)).x > 0.0 {
        d.y = smaa_search_diag(uv, vec2f(1.0, 1.0), true, true);
    }
    if d.x + d.y > 2.0 {
        let a = uv - d.x * px;
        let b = uv + d.y * px;
        let c = smaa_sample_edges_at(b, vec2i(1, 0));
        let left = 2.0 * smaa_sample_edges_at(a, vec2i(-1, 0)).y + smaa_sample_edges_at(a, vec2i(0, -1)).x;
        let right = 2.0 * c.y + c.x;
        w += smaa_area_diag(d, vec2f(left, right) * step(d, end_limit)).yx;
    }
    return w;
}

/// Детект углов: срезает бленд у острых углов (corner rounding, 0..100 → норм.).
fn smaa_corner_norm() -> f32 {
    return post.smaa.y / 100.0;
}

fn smaa_detect_horizontal_corner(weights: vec2f, texcoord: vec4f, d: vec2f) -> vec2f {
    let left_right = step(d.xy, d.yx);
    var rounding = (1.0 - smaa_corner_norm()) * left_right;
    rounding /= left_right.x + left_right.y; // ослабление центра длинной линии
    var factor = vec2f(1.0);
    factor.x -= rounding.x * smaa_sample_edges_at(texcoord.xy, vec2i(0, 1)).x;
    factor.x -= rounding.y * smaa_sample_edges_at(texcoord.zw, vec2i(1, 1)).x;
    factor.y -= rounding.x * smaa_sample_edges_at(texcoord.xy, vec2i(0, -2)).x;
    factor.y -= rounding.y * smaa_sample_edges_at(texcoord.zw, vec2i(1, -2)).x;
    return weights * clamp(factor, vec2f(0.0), vec2f(1.0));
}

fn smaa_detect_vertical_corner(weights: vec2f, texcoord: vec4f, d: vec2f) -> vec2f {
    let left_right = step(d.xy, d.yx);
    var rounding = (1.0 - smaa_corner_norm()) * left_right;
    rounding /= left_right.x + left_right.y;
    var factor = vec2f(1.0);
    factor.x -= rounding.x * smaa_sample_edges_at(texcoord.xy, vec2i(1, 0)).y;
    factor.x -= rounding.y * smaa_sample_edges_at(texcoord.zw, vec2i(1, 1)).y;
    factor.y -= rounding.x * smaa_sample_edges_at(texcoord.xy, vec2i(-2, 0)).y;
    factor.y -= rounding.y * smaa_sample_edges_at(texcoord.zw, vec2i(-2, 1)).y;
    return weights * clamp(factor, vec2f(0.0), vec2f(1.0));
}

@fragment
fn fs_smaa_weights(in: VsOut) -> @location(0) vec4f {
    let px = frame.viewport.zw;
    let pixcoord = in.uv * frame.viewport.xy;
    // Оффсеты SMAABlendingWeightCalculationVS (v вниз, HLSL-оригинал).
    let offset0 = in.uv.xyxy + px.xyxy * vec4f(-0.25, -0.125, 1.25, -0.125);
    let offset1 = in.uv.xyxy + px.xyxy * vec4f(-0.125, -0.25, -0.125, 1.25);
    let offset2 = vec4f(offset0.xz, offset1.yw) +
        vec4f(-2.0, 2.0, -2.0, 2.0) * frame.viewport.zwzw * f32(SMAA_MAX_SEARCH_STEPS);

    var e = smaa_sample_edges(in.uv);
    var w_h = vec2f(0.0); // горизонтальная пара (rg)
    var w_v = vec2f(0.0); // вертикальная пара (ba)

    if e.y > 0.0 { // Ребро с севера (по v-down = выше по экрану).
        // Диагонали: приоритет над ортогональю.
        w_h = smaa_diag_weights(in.uv, e);
        if w_h.x == -w_h.y {
            // Горизонтальный поиск (d — в пикселях).
            var coords: vec3f;
            coords.x = smaa_search_x_left(offset0.xy, offset2.x);
            coords.y = offset1.y; // @CROSSING_OFFSET: uv.y − 0.25 px
            var d = vec2f(coords.x, 0.0);
            let e1 = smaa_sample_edges(coords.xy).x;
            coords.z = smaa_search_x_right(offset0.zw, offset2.y);
            d.y = coords.z;
            d = abs(round(d * frame.viewport.x - pixcoord.xx));
            let sqrt_d = sqrt(d);
            let e2 = smaa_sample_edges_at(coords.zy, vec2i(1, 0)).x;
            w_h = smaa_area(sqrt_d, e1, e2);
            coords.y = in.uv.y;
            w_h = smaa_detect_horizontal_corner(w_h, coords.xyzy, d);
        } else {
            e.x = 0.0; // Диагональ найдена — вертикальную ветку пропускаем.
        }
    }

    if e.x > 0.0 { // Ребро с запада.
        var coords: vec3f;
        coords.y = smaa_search_y_up(offset1.xy, offset2.z);
        coords.x = offset0.x; // uv.x − 0.25 px
        var d = vec2f(coords.y, 0.0);
        let e1 = smaa_sample_edges(coords.xy).y;
        coords.z = smaa_search_y_down(offset1.zw, offset2.w);
        d.y = coords.z;
        d = abs(round(d * frame.viewport.y - pixcoord.yy));
        let sqrt_d = sqrt(d);
        let e2 = smaa_sample_edges_at(coords.xz, vec2i(0, 1)).y;
        w_v = smaa_area(sqrt_d, e1, e2);
        coords.x = in.uv.x;
        w_v = smaa_detect_vertical_corner(w_v, coords.xyxz, d);
    }

    return vec4f(w_h, w_v);
}

// === Neighborhood blending ================================================
// b0 color, b1 weights, b2 linear sampler.

@group(1) @binding(0) var blend_color_tex: texture_2d<f32>;
@group(1) @binding(1) var blend_weights_tex: texture_2d<f32>;
@group(1) @binding(2) var blend_sampler: sampler;

// A neighborhood coordinate moves along exactly one axis. Decode the two
// contributing texels before interpolation, including fractional offsets beyond
// one texel when strength is increased. This emulates sRGB bilinear reads
// on all supported unorm formats without double gamma or four texture loads.
fn smaa_linear_axis_sample(uv: vec2f, horizontal: bool) -> vec3f {
    let dims = vec2i(textureDimensions(blend_color_tex));
    let p = uv * vec2f(dims) - 0.5;
    let axis = select(vec2i(0, 1), vec2i(1, 0), horizontal);
    let base = select(vec2i(i32(round(p.x)), i32(floor(p.y))),
                      vec2i(i32(floor(p.x)), i32(round(p.y))), horizontal);
    let fraction = select(fract(p.y), fract(p.x), horizontal);
    let lo = clamp(base, vec2i(0), dims - 1);
    let hi = clamp(base + axis, vec2i(0), dims - 1);
    return mix(srgb_decode(textureLoad(blend_color_tex, lo, 0).rgb),
               srgb_decode(textureLoad(blend_color_tex, hi, 0).rgb), fraction);
}

@fragment
fn fs_smaa_blend(in: VsOut) -> @location(0) vec4f {
    let px = frame.viewport.zw;
    // SMAANeighborhoodBlendingVS offset: (+1,0) и (0,+1) соседи.
    let offset = in.uv.xyxy + px.xyxy * vec4f(1.0, 0.0, 0.0, 1.0);

    // Веса: Right/Top — у соседей, Bottom/Left — у себя (паритет сторон рёбер).
    var a: vec4f;
    a.x = textureSampleLevel(blend_weights_tex, blend_sampler, offset.xy, 0.0).a;
    a.y = textureSampleLevel(blend_weights_tex, blend_sampler, offset.zw, 0.0).g;
    let self_w = textureSampleLevel(blend_weights_tex, blend_sampler, in.uv, 0.0);
    a.z = self_w.z; // Left: own B.
    a.w = self_w.x; // Negative Y: own R.

    let debug = post.smaa.x < 0.0;
    // Не-канонический множитель силы (post.smaa.z, 0..2): масштабирует
    // субпиксельный сдвиг бленда. 1.0 = канонический SMAA; >1 сдвигает
    // дальше соседнего текселя — лёгкое гало у рёбер; 0 = passthrough.
    a = a * clamp(post.smaa.z, 0.0, 2.0);
    if dot(a, vec4f(1.0)) < 1e-5 {
        let c = textureSampleLevel(blend_color_tex, blend_sampler, in.uv, 0.0);
        return select(c, vec4f(self_w.rgb, 1.0), debug);
    }

    // До 4 линий через пиксель; выбираем направление с максимальным весом.
    let h = max(a.x, a.z) > max(a.y, a.w);
    var blending_offset = vec4f(0.0, a.y, 0.0, a.w);
    var blending_weight = vec2f(a.y, a.w);
    if h {
        blending_offset = vec4f(a.x, 0.0, a.z, 0.0);
        blending_weight = vec2f(a.x, a.z);
    }
    blending_weight /= dot(blending_weight, vec2f(1.0));

    let blending_coord = in.uv.xyxy + blending_offset * vec4f(px.x, px.y, -px.x, -px.y);
    // Linear-light neighborhood reconstruction, written once in manual sRGB.
    let c1 = smaa_linear_axis_sample(blending_coord.xy, h);
    let c2 = smaa_linear_axis_sample(blending_coord.zw, h);
    let mixed = c1 * blending_weight.x + c2 * blending_weight.y;
    let encoded = srgb_encode(clamp(mixed, vec3f(0.0), vec3f(1.0)));
    return vec4f(select(encoded, self_w.rgb, debug), 1.0);
}
