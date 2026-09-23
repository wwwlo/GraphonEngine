// Мягкие тени Tiny Glade (фаза 5b), экранный марч сквозь поле глубин
// теневого атласа. Для орто-солнца луч приёмника проецируется в одну точку
// атласа, поэтому «марч» вырожден в честный блокер-поиск: дуэт сэмплеров
// (линейный — гладкая глубина блокера, point — вердикт «геометрия точно
// перед приёмником», против acne) + диск тапов радиуса полутени
// (радиус ∝ дистанции приёмник-блокер — контактное затвердевание).
// Шум тапов вращается по кадру — дожимает теневой TAA (shadow_taa.wgsl).

#import "common.wgsl"

@group(1) @binding(0) var g_depth: texture_depth_2d;
@group(1) @binding(1) var shadow_atlas: texture_depth_2d;
@group(1) @binding(2) var g_normal_rough: texture_2d<f32>;
@group(1) @binding(3) var linear_sampler: sampler;

const TILE: f32 = 2048.0;     // тайл каскада в атласе 2×2
const TAPS: u32 = 12u;        // тапов полутени на пиксель
const SOFT: f32 = 0.14;       // tan(угловой радиус солнца): полутень ∝ дистанции
const GOLDEN: f32 = 2.399963;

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

@fragment
fn fs_march(in: VsOut) -> @location(0) f32 {
    let dims = vec2f(textureDimensions(g_depth));
    let pix = vec2i(in.uv * dims);
    let depth = textureLoad(g_depth, pix, 0);
    if (depth >= 1.0) {
        return 1.0; // небо
    }

    // Приёмник из главной глубины (NDC z уже [0,1] — см. common.wgsl).
    let world = world_pos(in.uv, depth);
    let n = oct_normal_world(textureSampleLevel(g_normal_rough, linear_sampler, in.uv, 0).xy);

    // Выбор каскада — как в light.wgsl.
    let view_dist = -(frame.view * vec4f(world, 1.0)).z;
    let k = cascade_index(view_dist);
    let vp = frame.csm[k];

    let radius = frame.csm_radii[k];
    let texel_world = 2.0 * radius / TILE;
    // Normal-offset против acne на наклонных приёмниках.
    let shifted = world + n * texel_world * 1.5;

    let c = vp * vec4f(shifted, 1.0);
    let z_r = c.z;
    let uv = c.xy * 0.5 + 0.5;
    let uv_tile = uv * 0.5 + cascade_tile(k);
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
