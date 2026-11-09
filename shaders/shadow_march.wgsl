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

// Тайл каскада (бывшая константа TILE) едет из Frame — зависит от
// настройки размера атласа узла «Мир» (shadow_extra.w); тексель каскада
// = 2·radius/tile. bias'ы и флаг мягкости — туда же (shadow_extra.xyz).
const TAPS: u32 = 12u;        // тапов полутени на пиксель
const GOLDEN: f32 = 2.399963;
const BLEND: f32 = 0.15;      // хвост интервала каскада с блендом со следующим
const FADE_BAND: f32 = 0.15;  // доля дальности теней, на которой тень гаснет

// «Линейный» сэмпл глубины атласа: билинейка вручную (textureSample
// запрещён в неструктурном потоке, textureSampleLevel не работает с depth).
fn atlas_bilinear(uv_tile: vec2f, tile: f32) -> f32 {
    let dims = vec2f(tile * 2.0);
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

// Вердикт каскада k для приёмника world с нормалью n.
// Все сэмплы зажаты в СВОЙ тайл: у края тайла в билинейку и тапы иначе
// подмешивались бы тексели соседнего каскада (тапы гуляют до ~50 текселей).
fn march_cascade(world: vec3f, n: vec3f, k: u32, seed: f32) -> f32 {
    let vp = frame.csm[k];

    let tile = frame.shadow_extra.w;
    let radius = frame.csm_radii[k];
    let texel_world = 2.0 * radius / tile;
    // Normal-offset против acne на наклонных приёмниках. Приёмник,
    // отвёрнутый от солнца (бэкфейс ткани/листвы — источник просвета),
    // смещается К солнцу: нормаль от света вгоняла бы пробу за собственную
    // глубину карточки — весь backlight глох на самозатенении (термин
    // гаснет в тени, light.wgsl). Для освещённых граней прежнее поведение.
    let sun_l = normalize(frame.sun_dir.xyz);
    let offset_n = select(sun_l, n, dot(n, sun_l) > 0.0);
    let shifted = world + offset_n * texel_world * frame.shadow_extra.x;

    let c = vp * vec4f(shifted, 1.0);
    let z_r = c.z;
    // v = 0.5 − 0.5·ndc.y: строка 0 тайла хранит light-ndc y = +1 — та же
    // конвенция, что project_to_uv; без переворота атлас читается зеркально.
    let uv_tile = vec2f(c.x * 0.5 + 0.5, 0.5 - c.y * 0.5) * 0.5 + cascade_tile(k);

    // Границы своего тайла с отступом в полтекселя.
    let half_tex = 0.5 / (tile * 2.0);
    let tile_lo = cascade_tile(k) + vec2f(half_tex);
    let tile_hi = cascade_tile(k) + vec2f(0.5 - half_tex);
    let uv_c = clamp(uv_tile, tile_lo, tile_hi);
    let depth_scale = 1.0 / abs(vp[2][2]);

    // Дуэт: линейный сэмпл — гладкая глубина блокера...
    let d_lin = atlas_bilinear(uv_c, tile);
    // ...point — вердикт о реальной геометрии в текселе (анти-acne).
    let atlas_px = vec2i(uv_c * vec2f(tile * 2.0));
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
    // Мягкие тени выключены (узел «Мир»): жёсткий вердикт дуэта —
    // блокер выше приёмника по лучу (gap > 0) — пиксель в свете.
    if (frame.shadow_extra.z < 0.5) {
        return 1.0;
    }

    // Полутень: радиус диска тапов ∝ зазору (контактное затвердевание);
    // масштаб — размер источника (tan углового радиуса, shadow_params.z;
    // 0 — диск не растёт, жёсткий вердикт дуэта выше).
    let soft = frame.shadow_params.z;
    let r_uv = min(gap * soft / (2.0 * radius), 0.05);
    if (r_uv < 0.3 / tile) {
        return 1.0; // диск меньше текселя — блокер далеко/нет
    }

    // Наклон приёмника относительно света: тап в стороне от приёмника лежит
    // на плоскости глубже/ближе — порог обязан расти с дистанцией тапа
    // (экстраполяция плоскости приёмника — суть дуэта линейный+point).
    let nl = clamp(dot(n, normalize(frame.sun_dir.xyz)), 0.2, 1.0);
    let tan_slope = sqrt(1.0 - nl * nl) / nl;
    let ang0 = seed * 6.2831853;

    var occluded = 0.0;
    for (var i = 0u; i < TAPS; i++) {
        let fi = f32(i) + 0.5;
        let ang = ang0 + fi * GOLDEN;
        let rr = sqrt((fi + seed * 0.5) / f32(TAPS)) * r_uv;
        let offset = vec2f(cos(ang), sin(ang)) * rr * 0.5;
        let d_tap = atlas_bilinear(clamp(uv_tile + offset, tile_lo, tile_hi), tile);
        // Ожидаемый порог:(world-шаг тапа) × наклон + тексельный минимум.
        let world_step = length(offset) * 2.0 * radius;
        let bias_tap = world_step * tan_slope + texel_world * frame.shadow_extra.y;
        if ((z_r - d_tap) * depth_scale > bias_tap) {
            occluded += 1.0;
        }
    }
    return 1.0 - occluded / f32(TAPS);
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
    // Зерно диска тапов привязано к МИРУ (те же плоскости, что в SSAO):
    // экранный pix заставлял полутень ползти по поверхности при движении.
    let seed = hash12(vec2f(
        dot(world, vec3f(0.9873, 0.1618, 0.5492)),
        dot(world, vec3f(0.3998, 0.8341, 0.2743)),
    ) + vec2f(frame.params.x * 7.0, -frame.params.x * 13.0));

    var vis = march_cascade(world, n, k, seed);
    // Хвост интервала каскада — плавный бленд со следующим: жёсткий
    // переключатель виден линией (скачок плотности текселей ~2× и биаса).
    // Оба вердикта с одним seed — шум в бленде коррелирован, TAA дожимает.
    // Бленд только между АКТИВНЫМИ каскадами (последний не смешивается).
    if (k + 1u < u32(frame.shadow_params.x)) {
        let far_k = cascade_split_far(k);
        let band = BLEND * (far_k - cascade_split_near(k));
        if (band > 0.0 && view_dist > far_k - band) {
            let t = smoothstep(0.0, 1.0, (view_dist - (far_k - band)) / band);
            vis = mix(vis, march_cascade(world, n, k + 1u, seed), t);
        }
    }
    // Фейд у границы дальности теней (shadow_params.y): за ней данных в
    // атласе нет — тень плавно гаснет, без жёсткой линии обрыва. При
    // дальности ≥ far камеры фейд недостижим — поведение прежнее.
    let max_d = frame.shadow_params.y;
    if (max_d > 0.0 && max_d < frame.misc.y) {
        let fade = 1.0 - smoothstep(max_d * (1.0 - FADE_BAND), max_d, view_dist);
        vis = mix(1.0, vis, fade);
    }
    return vis;
}
