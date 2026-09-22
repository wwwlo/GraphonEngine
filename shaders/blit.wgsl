// Вывод кадра в свопчейн (фаза 5: AMD FidelityFX FSR 1.0, порт ffx_fsr1.h —
// © 2021 Advanced Micro Devices, Inc., MIT).
//   render_scale < 1: EASU (sharpened → upscaled, полный размер) + RCAS
//   (upscaled → вывод) — апскейл с реконструкцией краёв и шарпенинг после.
//   render_scale = 1: обычный блит sharpened → вывод (CAS отработал раньше).
// Константы EASU считаются из frame.taa.yz (масштаб вход/выход по осям);
// резкость RCAS — frame.post.w (стопы, FsrRcasCon).

struct Frame {
    view_proj: mat4x4f,
    inv_view_proj: mat4x4f,
    view: mat4x4f,
    inv_view: mat4x4f,
    camera_pos: vec4f,
    params: vec4f,
    misc: vec4f,
    sun_dir: vec4f,
    sun_color: vec4f,
    ambient_sky: vec4f,
    ambient_ground: vec4f,
    csm_splits: vec4f,
    csm_radii: vec4f,
    csm: array<mat4x4f, 4>,
    prev_view_proj: mat4x4f,
    taa: vec4f,         // x = alpha, yz = масштаб EASU (in/out), w = 0
    fog: vec4f,         // x = density, y = falloff, z = tan_half, w = render_scale
    post: vec4f,        // x = cas (натив), y = ssr, z = gi, w = rcas (апскейл)
}

@group(0) @binding(0) var<uniform> frame: Frame;
@group(1) @binding(0) var src: texture_2d<f32>;
@group(1) @binding(1) var src_sampler: sampler;

struct VsOut {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
};

@vertex
fn vs_fullscreen(@builtin(vertex_index) vi: u32) -> VsOut {
    var p = array<vec2f, 3>(vec2f(-1.0, -3.0), vec2f(3.0, 1.0), vec2f(-1.0, 1.0));
    let xy = p[vi];
    var out: VsOut;
    out.pos = vec4f(xy, 0.0, 1.0);
    out.uv = vec2f(xy.x * 0.5 + 0.5, 0.5 - xy.y * 0.5);
    return out;
}

// === Нативный путь: обычная копия ==========================================

@fragment
fn fs_blit(in: VsOut) -> @location(0) vec4f {
    return textureSample(src, src_sampler, in.uv);
}

// === FSR 1.0 EASU ==========================================================
// Порт FSR_EASU_F: 12-tap ядро с анизотропной реконструкцией краёв.
// Тапы (top-left origin, y вниз):
//     b c
//   e f g h
//   i j k l
//     n o

fn easu_tap(base: vec2i, off: vec2i, dims: vec2u) -> vec3f {
    let c = clamp(base + off, vec2i(0), vec2i(dims) - vec2i(1));
    return textureLoad(src, c, 0).rgb;
}

// Накопление одного тапа: вес — приближение lanczos2 без sinc/sqrt.
fn easu_accum(
    aC: ptr<function, vec3f>,
    aW: ptr<function, f32>,
    off: vec2f,
    dir: vec2f,
    len: vec2f,
    lob: f32,
    clp: f32,
    c: vec3f,
) {
    // Поворот смещения по направлению края.
    var v = vec2f(off.x * dir.x + off.y * dir.y, off.x * (-dir.y) + off.y * dir.x);
    // Анизотропия.
    v *= len;
    var d2 = v.x * v.x + v.y * v.y;
    d2 = min(d2, clp);
    var wB = 2.0 / 5.0 * d2 + -1.0;
    var wA = lob * d2 + -1.0;
    wB *= wB;
    wA *= wA;
    wB = 25.0 / 16.0 * wB + -(25.0 / 16.0 - 1.0);
    let w = wB * wA;
    *aC += c * w;
    *aW += w;
}

// Направление и длина градиента по bilinear-весу одного из 4 сабпикселей.
fn easu_set(
    dir: ptr<function, vec2f>,
    len: ptr<function, f32>,
    pp: vec2f,
    biS: bool,
    biT: bool,
    biU: bool,
    biV: bool,
    lA: f32,
    lB: f32,
    lC: f32,
    lD: f32,
    lE: f32,
) {
    var w = 0.0;
    if (biS) { w = (1.0 - pp.x) * (1.0 - pp.y); }
    if (biT) { w = pp.x * (1.0 - pp.y); }
    if (biU) { w = (1.0 - pp.x) * pp.y; }
    if (biV) { w = pp.x * pp.y; }
    // Направление — «плюс»-разность; длина гасится при развороте градиента.
    let dc = lD - lC;
    let cb = lC - lB;
    var lenX = max(abs(dc), abs(cb));
    lenX = 1.0 / lenX;
    let dirX = lD - lB;
    (*dir).x += dirX * w;
    lenX = clamp(abs(dirX) * lenX, 0.0, 1.0);
    lenX *= lenX;
    *len += lenX * w;
    let ec = lE - lC;
    let ca = lC - lA;
    var lenY = max(abs(ec), abs(ca));
    lenY = 1.0 / lenY;
    let dirY = lE - lA;
    (*dir).y += dirY * w;
    lenY = clamp(abs(dirY) * lenY, 0.0, 1.0);
    lenY *= lenY;
    *len += lenY * w;
}

@fragment
fn fs_easu(in: VsOut) -> @location(0) vec4f {
    let dims = textureDimensions(src);
    let scale = frame.taa.yz;
    // Позиция выходного пикселя во входных текселях (top-left origin).
    var pp = (floor(in.pos.xy) + vec2f(0.5)) * scale - vec2f(0.5);
    let fp = floor(pp);
    pp -= fp;
    let base = vec2i(fp);

    // Ядро 12 тапов.
    let b = easu_tap(base, vec2i(0, -1), dims);
    let c = easu_tap(base, vec2i(1, -1), dims);
    let e = easu_tap(base, vec2i(-1, 0), dims);
    let f = easu_tap(base, vec2i(0, 0), dims);
    let g = easu_tap(base, vec2i(1, 0), dims);
    let h = easu_tap(base, vec2i(2, 0), dims);
    let i = easu_tap(base, vec2i(-1, 1), dims);
    let j = easu_tap(base, vec2i(0, 1), dims);
    let k = easu_tap(base, vec2i(1, 1), dims);
    let l = easu_tap(base, vec2i(2, 1), dims);
    let n = easu_tap(base, vec2i(0, 2), dims);
    let o = easu_tap(base, vec2i(1, 2), dims);

    // Простейшая luma ×2 (2 MAD на канал).
    let bL = dot(vec3f(0.5, 1.0, 0.5), b);
    let cL = dot(vec3f(0.5, 1.0, 0.5), c);
    let iL = dot(vec3f(0.5, 1.0, 0.5), i);
    let jL = dot(vec3f(0.5, 1.0, 0.5), j);
    let fL = dot(vec3f(0.5, 1.0, 0.5), f);
    let eL = dot(vec3f(0.5, 1.0, 0.5), e);
    let kL = dot(vec3f(0.5, 1.0, 0.5), k);
    let lL = dot(vec3f(0.5, 1.0, 0.5), l);
    let hL = dot(vec3f(0.5, 1.0, 0.5), h);
    let gL = dot(vec3f(0.5, 1.0, 0.5), g);
    let oL = dot(vec3f(0.5, 1.0, 0.5), o);
    let nL = dot(vec3f(0.5, 1.0, 0.5), n);

    var dir = vec2f(0.0);
    var len = 0.0;
    easu_set(&dir, &len, pp, true, false, false, false, bL, eL, fL, gL, jL);
    easu_set(&dir, &len, pp, false, true, false, false, cL, fL, gL, hL, kL);
    easu_set(&dir, &len, pp, false, false, true, false, fL, iL, jL, kL, nL);
    easu_set(&dir, &len, pp, false, false, false, true, gL, jL, kL, lL, oL);

    // Нормировка направления, форма ядра по длине.
    let dir2 = dir * dir;
    var dirR = dir2.x + dir2.y;
    let zro = dirR < 1.0 / 32768.0;
    dirR = inverseSqrt(dirR);
    let rr = select(dirR, 1.0, zro);
    dir.x = select(dir.x, 1.0, zro);
    dir *= vec2f(rr);
    len *= 0.5;
    len *= len;
    let stretch = (dir.x * dir.x + dir.y * dir.y) / max(abs(dir.x), abs(dir.y));
    let len2 = vec2f(1.0 + (stretch - 1.0) * len, 1.0 + -0.5 * len);
    let lob = 0.5 + (1.0 / 4.0 - 0.04 - 0.5) * len;
    let clp = 1.0 / lob;

    // Накопление с min/max клампом по 4 ближайшим (против колец).
    let min4 = min(min(min(f, g), j), k);
    let max4 = max(max(max(f, g), j), k);

    var aC = vec3f(0.0);
    var aW = 0.0;
    easu_accum(&aC, &aW, vec2f(0.0, -1.0) - pp, dir, len2, lob, clp, b);
    easu_accum(&aC, &aW, vec2f(1.0, -1.0) - pp, dir, len2, lob, clp, c);
    easu_accum(&aC, &aW, vec2f(-1.0, 1.0) - pp, dir, len2, lob, clp, i);
    easu_accum(&aC, &aW, vec2f(0.0, 1.0) - pp, dir, len2, lob, clp, j);
    easu_accum(&aC, &aW, vec2f(0.0, 0.0) - pp, dir, len2, lob, clp, f);
    easu_accum(&aC, &aW, vec2f(-1.0, 0.0) - pp, dir, len2, lob, clp, e);
    easu_accum(&aC, &aW, vec2f(1.0, 1.0) - pp, dir, len2, lob, clp, k);
    easu_accum(&aC, &aW, vec2f(2.0, 1.0) - pp, dir, len2, lob, clp, l);
    easu_accum(&aC, &aW, vec2f(2.0, 0.0) - pp, dir, len2, lob, clp, h);
    easu_accum(&aC, &aW, vec2f(1.0, 0.0) - pp, dir, len2, lob, clp, g);
    easu_accum(&aC, &aW, vec2f(1.0, 2.0) - pp, dir, len2, lob, clp, o);
    easu_accum(&aC, &aW, vec2f(0.0, 2.0) - pp, dir, len2, lob, clp, n);

    let pix = clamp(aC / aW, min4, max4);
    return vec4f(pix, 1.0);
}

// === FSR 1.0 RCAS ==========================================================
// Порт FSR_RCAS_F: robust CAS по 3×3 окрестности.

const FSR_RCAS_LIMIT: f32 = 0.25 - 1.0 / 16.0;

fn rcas_load(coords: vec2i, dims: vec2u) -> vec3f {
    let c = clamp(coords, vec2i(0), vec2i(dims) - vec2i(1));
    return textureLoad(src, c, 0).rgb;
}

@fragment
fn fs_rcas(in: VsOut) -> @location(0) vec4f {
    let dims = textureDimensions(src);
    let sp = vec2i(in.pos.xy);
    // Алгоритму нужна минимальная 3×3 окрестность:
    //     b
    //   d e f
    //     h
    let b = rcas_load(sp + vec2i(0, -1), dims);
    let d = rcas_load(sp + vec2i(-1, 0), dims);
    let e = rcas_load(sp, dims);
    let f = rcas_load(sp + vec2i(1, 0), dims);
    let h = rcas_load(sp + vec2i(0, 1), dims);

    // Luma ×2.
    let bL = dot(vec3f(0.5, 1.0, 0.5), b);
    let dL = dot(vec3f(0.5, 1.0, 0.5), d);
    let eL = dot(vec3f(0.5, 1.0, 0.5), e);
    let fL = dot(vec3f(0.5, 1.0, 0.5), f);
    let hL = dot(vec3f(0.5, 1.0, 0.5), h);

    // Детектор шума (не используется: FSR_RCAS_DENOISE выключен).
    let mn = min(min(min(b, d), min(f, h)), e);
    let mx = max(max(max(b, d), max(f, h)), e);
    let lobeR = max(-(min(mn.r, e.r) / (4.0 * max(mx.r, e.r))), ((1.0 - max(mx.r, e.r)) / (4.0 * min(mn.r, e.r) - 4.0)));
    let lobeG = max(-(min(mn.g, e.g) / (4.0 * max(mx.g, e.g))), ((1.0 - max(mx.g, e.g)) / (4.0 * min(mn.g, e.g) - 4.0)));
    let lobeB = max(-(min(mn.b, e.b) / (4.0 * max(mx.b, e.b))), ((1.0 - max(mx.b, e.b)) / (4.0 * min(mn.b, e.b) - 4.0)));
    var lobe = max(-FSR_RCAS_LIMIT, min(max(lobeR, max(lobeG, lobeB)), 0.0));
    // FsrRcasCon: sharpness = exp2(-stops).
    lobe *= exp2(-frame.post.w);

    let rcpL = 1.0 / (4.0 * lobe + 1.0);
    let pix = (lobe * (b + d + h + f) + e) * rcpL;
    return vec4f(pix, 1.0);
}
