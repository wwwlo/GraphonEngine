// Мягкие тени Tiny Glade (фаза 5b), экранный марч сквозь поле глубин
// теневого атласа. Для орто-солнца луч приёмника проецируется в одну точку
// атласа, поэтому «марч» вырожден в честный блокер-поиск: дуэт сэмплеров
// (линейный — гладкая глубина блокера, point — вердикт «геометрия точно
// перед приёмником», против acne) + диск тапов радиуса полутени
// (радиус ∝ дистанции приёмник-блокер — контактное затвердевание).
// Шум тапов вращается по кадру — дожимает теневой TAA (shadow_taa.wgsl).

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
    taa: vec4f,         // w = вес истории теневого TAA
    fog: vec4f,
    post: vec4f,
}

@group(0) @binding(0) var<uniform> frame: Frame;
@group(1) @binding(0) var g_depth: texture_depth_2d;
@group(1) @binding(1) var shadow_atlas: texture_depth_2d;
@group(1) @binding(2) var g_normal_rough: texture_2d<f32>;
@group(1) @binding(3) var linear_sampler: sampler;

const TILE: f32 = 2048.0;     // тайл каскада в атласе 2×2
const TAPS: u32 = 12u;        // тапов полутени на пиксель
const SOFT: f32 = 0.14;       // tan(угловой радиус солнца): полутень ∝ дистанции
const GOLDEN: f32 = 2.399963;

fn oct_decode(enc: vec2f) -> vec3f {
    var p = enc * 2.0 - 1.0;
    var z = 1.0 - abs(p.x) - abs(p.y);
    if (z < 0.0) {
        p = (vec2f(1.0) - abs(vec2f(p.y, p.x)))
            * vec2f(select(1.0, -1.0, p.x < 0.0), select(1.0, -1.0, p.y < 0.0));
    }
    return normalize(vec3f(p, z));
}

fn hash12(p: vec2f) -> f32 {
    var p3 = fract(vec3f(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return fract((p3.x + p3.y) * p3.z);
}

// «Линейный» сэмпл глубины атласа: билинейка вручную (textureSample
// запрещён в неструктурном потоке, textureSampleLevel не работает с depth).
fn atlas_bilinear(uv_tile: vec2f) -> f32 {
    let dims = vec2f(TILE * 2.0);
    let p = uv_tile * dims - vec2f(0.5);
    let base = floor(p);
    let f = p - base;
    let lo = vec2i(0);
    let hi = vec2i(dims) - vec2i(1);
    let c = clamp(vec2i(base), lo, hi);
    let d00 = textureLoad(shadow_atlas, c, 0);
    let d10 = textureLoad(shadow_atlas, clamp(c + vec2i(1, 0), lo, hi), 0);
    let d01 = textureLoad(shadow_atlas, clamp(c + vec2i(0, 1), lo, hi), 0);
    let d11 = textureLoad(shadow_atlas, clamp(c + vec2i(1, 1), lo, hi), 0);
    return mix(mix(d00, d10, f.x), mix(d01, d11, f.x), f.y);
}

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

@fragment
fn fs_march(in: VsOut) -> @location(0) f32 {
    let dims = vec2f(textureDimensions(g_depth));
    let pix = vec2i(in.uv * dims);
    let depth = textureLoad(g_depth, pix, 0);
    if (depth >= 1.0) {
        return 1.0; // небо
    }

    // Приёмник из главной глубины. WebGPU NDC z уже в [0,1] — НЕ GL-овский
    // depth*2-1: из-за него точка уезжала вдоль луча и тени «пропадали».
    let ndc = vec3f(in.uv.x * 2.0 - 1.0, 1.0 - in.uv.y * 2.0, depth);
    let p4 = frame.inv_view_proj * vec4f(ndc, 1.0);
    let world = p4.xyz / p4.w;

    let g1 = textureSampleLevel(g_normal_rough, linear_sampler, in.uv, 0);
    let n_view = oct_decode(g1.xy);
    let n = normalize((frame.inv_view * vec4f(n_view, 0.0)).xyz);

    // Выбор каскада — как в light.wgsl.
    let view_dist = -(frame.view * vec4f(world, 1.0)).z;
    var k = 3u;
    if (view_dist <= frame.csm_splits.x) { k = 0u; }
    else if (view_dist <= frame.csm_splits.y) { k = 1u; }
    else if (view_dist <= frame.csm_splits.z) { k = 2u; }
    let vp = frame.csm[k];

    let radius = frame.csm_radii[k];
    let texel_world = 2.0 * radius / TILE;
    // Normal-offset против acne на наклонных приёмниках.
    let shifted = world + n * texel_world * 1.5;

    let c = vp * vec4f(shifted, 1.0);
    let z_r = c.z;
    let uv = c.xy * 0.5 + 0.5;
    let tile = vec2f(f32(k % 2u), f32(k / 2u)) * 0.5;
    let uv_tile = uv * 0.5 + tile;
    let depth_scale = 1.0 / abs(vp[2][2]);

    // Дуэт: линейный сэмпл — гладкая глубина блокера...
    let d_lin = atlas_bilinear(uv_tile);
    // ...point — вердикт о реальной геометрии в текселе (анти-acne).
    let atlas_px = vec2i(uv_tile * vec2f(TILE * 2.0));
    let d_pnt = textureLoad(shadow_atlas, atlas_px, 0);

    // Блокер ближе приёмника по лучу → зазор отрицательный → тень.
    let gap_pnt = (d_pnt - z_r) * depth_scale;
    if (gap_pnt < -0.5 * texel_world) {
        return 0.0;
    }
    let gap = (d_lin - z_r) * depth_scale;
    if (d_lin >= 0.9999) {
        return 1.0; // выше приёмника по лучу пусто
    }
    if (gap <= 0.0) {
        return 0.0;
    }

    // Полутень: радиус диска тапов ∝ зазору (контактное затвердевание).
    let r_uv = min(gap * SOFT / (2.0 * radius), 0.05);
    if (r_uv < 0.3 / TILE) {
        return 1.0; // диск меньше текселя — блокер далеко/нет
    }

    let texel_atlas = 1.0 / (TILE * 2.0);
    // Наклон приёмника относительно света: тап в стороне от приёмника лежит
    // на плоскости глубже/ближе — порог обязан расти с дистанцией тапа
    // (экстраполяция плоскости приёмника — суть дуэта линейный+point).
    let nl = clamp(dot(n, normalize(frame.sun_dir.xyz)), 0.2, 1.0);
    let tan_slope = sqrt(1.0 - nl * nl) / nl;
    let seed = hash12(vec2f(f32(pix.x), f32(pix.y))
        + vec2f(frame.params.x * 7.0, -frame.params.x * 13.0));
    let ang0 = seed * 6.2831853;

    var occluded = 0.0;
    for (var i = 0u; i < TAPS; i++) {
        let fi = f32(i) + 0.5;
        let ang = ang0 + fi * GOLDEN;
        let rr = sqrt((fi + seed * 0.5) / f32(TAPS)) * r_uv;
        let offset = vec2f(cos(ang), sin(ang)) * rr * 0.5;
        let tap_uv = uv_tile + offset;
        let d_tap = atlas_bilinear(clamp(tap_uv, vec2f(0.5 * texel_atlas), vec2f(1.0 - 0.5 * texel_atlas)));
        // Ожидаемый порог:(world-шаг тапа) × наклон + тексельный минимум.
        let world_step = length(offset) * 2.0 * radius;
        let bias_tap = world_step * tan_slope + texel_world * 0.8;
        if ((z_r - d_tap) * depth_scale > bias_tap) {
            occluded += 1.0;
        }
    }
    return 1.0 - occluded / f32(TAPS);
}
