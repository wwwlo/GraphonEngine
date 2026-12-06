// BVH-фолбэк SSR с компакцией промахов (фаза 5c, Tiny Glade §9).
//
// 1) cs_compact: атомарная компакция — пиксели с маской промаха
//    упаковываются в список (x | y<<16), счётчик — слово 0 буфера.
// 2) cs_fallback: поток = элемент списка; отражённый луч сэмплируется из
//    той же GGX/VNDF-лобы по roughness, что в основном SSR, и трассируется по
//    прокси-BVH сцены (общий трейсер в proxies.wgsl: земля-плоскость,
//    сферы, OBB). Попадание, спроецированное в экран, читает LightBuffer
//    (реальный зашейженный объект); ОФФСКРИН-попадание шейдится NEE
//    (proxy_direct_light из proxy_shading.wgsl — солнце/огни/ambient,
//    план отражений Этап 3). Промах трассировки — префильтр окружения
//    env_spec (пасс env_spec, Этап 1): тот же радианс, что у видимого неба
//    (аналитика/HDRI/sky-граф), с размытием по шероховатости; при
//    выключенном IBL (frame.sky.w) — процедурное небо.
// Компакция гарантирует: тяжёлый трейсинг выполняют только потоки промахов.

#import "common.wgsl"
#import "proxies.wgsl"
#import "triangle_query.wgsl"

@group(1) @binding(0) var ssr_mask: texture_2d<f32>;
@group(1) @binding(1) var<storage, read_write> miss_list: array<atomic<u32>>;
@group(1) @binding(2) var scene: texture_2d<f32>;
@group(1) @binding(3) var g_depth: texture_depth_2d;
@group(1) @binding(4) var g_normal_rough: texture_2d<f32>;
@group(1) @binding(5) var g_metal: texture_2d<f32>;
// Альбедо: окраска F0 металлов (паритет с ssr.wgsl/shading.wgsl) и декод
// шероховатости в режимах RG16/RGB10A2 (g1_rough) — lod неба-фолбэка.
@group(1) @binding(6) var g_albedo_ao: texture_2d<f32>;
@group(1) @binding(7) var reflect_out: texture_storage_2d<rgba16float, write>;
@group(1) @binding(8) var linear_sampler: sampler;
// proxies (storage, read) объявлен в proxies.wgsl на group(1) binding(9).
// Префильтр окружения env_spec (пасс env_spec) — небо-фолбэк, Этап 3.
@group(1) @binding(10) var env_spec: texture_cube<f32>;
// Параметры reflection-проб (Этап 4 плана «аналог HDRP»): полный промах
// в объёме пробы покрывает gi_apply — небо-фолбэк там гасим. Декларация
// и вес — здесь (номера биндингов свои у gi_apply/ssr_fallback).
@group(1) @binding(11) var<uniform> probe_params_fb: array<ProbeParamsFb, 16>;
// Маска GBuffer (R32U): код reflection-пробы объекта (биты 25..29, этап Г):
// Off — небо не гасим, Simple — гасим только якорной пробой.
@group(1) @binding(12) var g_mask: texture_2d<u32>;
// Тот же blue-noise тайл 64², что у основного SSR: общий шумовой
// паттерн вместо белого hash-шума упрощает пространственный денойз.
@group(1) @binding(13) var blue_noise: texture_2d<f32>;

// Зеркало ProbeParams из gi_apply.wgsl (7 vec4 на пробу; раскладка
// упаковки — renderer_prepare.rs).
struct ProbeParamsFb {
    pos_radius: vec4f, // xyz = точка захвата, w = радиус сферы (0 — пуст; у бокса 1.0)
    blend_int: vec4f,  // x = ширина кромки бленда, y = интенсивность, z = форма (0 сфера / 1 бокс), w = box projection
    box_center: vec4f, // xyz = мировой центр бокса
    box_ext: vec4f,    // xyz = полуразмеры бокса
    inv_rot0: vec4f,   // обратный поворот бокса (мир → локаль), строки
    inv_rot1: vec4f,
    inv_rot2: vec4f,
}

// Вес влияния проб в точке (0..1, максимум по объёмам). Сфера — как в v1;
// бокс — SDF с фейдом от граней (зеркало probe_weight в gi_apply.wgsl).
// pcode — код пробы объекта (этап Г): 1 → 0 (Off), 2+n → только слот n.
fn probe_influence_fb(world: vec3f, pcode: u32) -> f32 {
    if (pcode == 1u) {
        return 0.0;
    }
    var w = 0.0;
    for (var i = 0u; i < 16u; i++) {
        if (pcode >= 2u && i != pcode - 2u) {
            continue; // Simple: только якорная проба
        }
        let p = probe_params_fb[i];
        if (p.pos_radius.w <= 0.0) {
            continue;
        }
        var wi = 0.0;
        if (p.blend_int.z < 0.5) {
            let d = distance(world, p.pos_radius.xyz);
            wi = 1.0 - smoothstep(p.pos_radius.w - p.blend_int.x, p.pos_radius.w, d);
        } else {
            let d0 = world - p.box_center.xyz;
            let pl = vec3f(
                dot(p.inv_rot0.xyz, d0),
                dot(p.inv_rot1.xyz, d0),
                dot(p.inv_rot2.xyz, d0),
            );
            let q = abs(pl) - p.box_ext.xyz;
            if (q.x <= 0.0 && q.y <= 0.0 && q.z <= 0.0) {
                let d_in = -max(q.x, max(q.y, q.z));
                wi = smoothstep(0.0, max(p.blend_int.x, 1e-3), d_in);
            }
        }
        w = max(w, wi);
    }
    return clamp(w, 0.0, 1.0);
}

// Зеркало ENV_SPEC_MIPS в env_spec_bake.wgsl/shading.wgsl.
const ENV_SPEC_MIPS: f32 = 8.0;
// Общий A/B с основным SSR: =0 возвращает прежний идеальный fallback,
// поэтому GRAPHON_SSR_VNDF=0 сравнивает старый конвейер без гибрида путей.
const SSR_VNDF: bool = true;

// Зеркало sample_ggx_vndf из ssr.wgsl (Heitz 2018, изотропный GGX).
// Fallback обязан продолжать ту же GGX-лобу, а не заменять промахи основного
// марча идеальным зеркалом: иначе чёткий BVH/on-screen хит перекрывает roughness.
fn sample_ggx_vndf(n: vec3f, v: vec3f, alpha: f32, xi: vec2f) -> vec3f {
    let t = normalize(cross(
        select(vec3f(0.0, 1.0, 0.0), vec3f(1.0, 0.0, 0.0), abs(n.y) > 0.999),
        n,
    ));
    let b = cross(n, t);
    let vl = vec3f(dot(v, t), dot(v, b), dot(v, n));
    let vh = normalize(vec3f(alpha * vl.x, alpha * vl.y, vl.z));
    let lensq = vh.x * vh.x + vh.y * vh.y;
    let tt = select(
        vec3f(1.0, 0.0, 0.0),
        vec3f(-vh.y, vh.x, 0.0) * inverseSqrt(lensq),
        lensq > 0.0,
    );
    let bb = cross(vh, tt);
    let r = sqrt(xi.x);
    let phi = 6.28318530718 * xi.y;
    let t1 = r * cos(phi);
    let t2 = r * sin(phi);
    let s = 0.5 * (1.0 + vh.z);
    let t2b = (1.0 - s) * sqrt(max(0.0, 1.0 - t1 * t1)) + s * t2;
    let nh = t1 * tt + t2b * bb + sqrt(max(0.0, 1.0 - t1 * t1 - t2b * t2b)) * vh;
    let hl = normalize(vec3f(alpha * nh.x, alpha * nh.y, max(0.0, nh.z)));
    return normalize(t * hl.x + b * hl.y + n * hl.z);
}

@compute @workgroup_size(64)
fn cs_zero(@builtin(global_invocation_id) gid: vec3u) {
    if (gid.x == 0u) {
        atomicStore(&miss_list[0], 0u);
    }
}

// 2D-сетка (8×8): плоский gid.x упирался в лимит 65535 групп на измерение
// при render scale > 1 (pixels/64 > 65535 уже на ~2048²+). Плоский индекс
// собираем из 2D global id по ширине текстуры.
@compute @workgroup_size(8, 8)
fn cs_compact(@builtin(global_invocation_id) gid: vec3u) {
    let dims = textureDimensions(ssr_mask);
    let i = gid.y * dims.x + gid.x;
    if (i >= dims.x * dims.y) {
        return;
    }
    let pix = vec2u(i % dims.x, i / dims.x);
    let m = textureLoad(ssr_mask, vec2i(pix), 0).r;
    if (m > 0.5) {
        let slot = atomicAdd(&miss_list[0], 1u);
        atomicStore(&miss_list[1u + slot], pix.x | (pix.y << 16u));
    }
}

@compute @workgroup_size(8, 8)
fn cs_fallback(@builtin(global_invocation_id) gid: vec3u) {
    let count = atomicLoad(&miss_list[0]);
    // Плоский индекс из 2D-сетки (см. cs_compact); лишние потоки
    // отсекаются count из списка промахов.
    let i = gid.y * textureDimensions(g_depth).x + gid.x;
    if (i >= count) {
        return;
    }
    let packed = atomicLoad(&miss_list[1u + i]);
    let pix = vec2u(packed & 0xffffu, packed >> 16u);
    let uv = (vec2f(pix) + vec2f(0.5)) / vec2f(textureDimensions(g_depth));

    let depth = textureLoad(g_depth, vec2i(pix), 0);
    if (depth >= 1.0) {
        return;
    }
    let world = world_pos(uv, depth);

    let g1 = textureLoad(g_normal_rough, vec2i(pix), 0);
    let g0 = textureLoad(g_albedo_ao, vec2i(pix), 0);
    let g2 = textureLoad(g_metal, vec2i(pix), 0);
    // BVH, NEE и environment работают в мире — нормаль тоже переводим из view.
    let n = g1_normal_world(g1);
    let rough = g1_rough(g0, g1);
    let trace_enabled = rough <= frame.output.z;
    let metal = g2.r;
    // F0 металла окрашивается альбедо — паритет с shading.wgsl.
    let f0 = mix(vec3f(0.04), g0.rgb, metal);

    let v = normalize(frame.camera_pos.xyz - world);
    let r_base = reflect(-v, n);
    // Та же стохастическая GGX-лоба и тот же blue-noise паттерн, что в
    // ssr.wgsl: α = rough², два тапа тайла + золотая фаза по кадрам.
    // Сходимость и пространственный денойз обеспечивает ssr_accumulate.
    let bn_uv = (vec2f(pix) + vec2f(0.5)) / 64.0;
    let bn = vec2f(
        textureSampleLevel(blue_noise, linear_sampler, bn_uv, 0.0).r,
        textureSampleLevel(blue_noise, linear_sampler, bn_uv + vec2f(0.5, 0.31), 0.0).r,
    );
    let xi = vec2f(
        fract(bn.x + frame.shadows.y * 0.61803398875),
        fract(bn.y + frame.shadows.y * 0.38196601125),
    );
    let alpha = pow(max(rough, 0.045), 2.0);
    let h = sample_ggx_vndf(n, v, alpha, xi);
    let r_sample = normalize(reflect(-v, h));
    let valid_dir = dot(n, r_sample) > 0.0;
    let r = select(r_base, r_sample, trace_enabled && SSR_VNDF && valid_dir);

    // Небо-фолбэк: префильтр окружения из пасса env_spec — тот же радианс,
    // что у видимого неба (аналитика/HDRI/sky-граф, солнечный диск в бейке),
    // размытие по шероховатости пикселя. Куб актуален только при включённом
    // IBL (frame.sky.w — иначе бейк мимо GPU); выключен — процедурное небо.
    let sky_prefilter = textureSampleLevel(
        env_spec, linear_sampler, r, rough * (ENV_SPEC_MIPS - 1.0),
    ).rgb;
    let sky_procedural = sky_radiance(r, frame.sun_dir.w * 0.2) * 0.6;
    // В объёме reflection-проб небо-фолбэк не пишем — пиксель покроет
    // gi_apply пробой (иначе двойной радианс: небо + проба).
    let pcode = (textureLoad(g_mask, vec2i(pix), 0).x
        >> MASK_PROBE_SHIFT) & MASK_PROBE_MASK;
    let probe_w = probe_influence_fb(world, pcode);
    let sky_refl = select(sky_procedural, sky_prefilter, frame.sky.w > 0.5)
        * (1.0 - probe_w);

    // Трасса по прокси-сцене (BVH + земля); попадание шейдится по месту
    // попадания (Этап 3): on-screen — LightBuffer, оффскрин — NEE.
    // Сэмпл под поверхностью не трассируем: остаётся префильтрованное небо,
    // а не чёткий идеальный луч (такой сэмпл отсеивает и основной SSR).
    var reflection = sky_refl;
    if (trace_enabled && (!SSR_VNDF || valid_dir) && rt_enabled()) {
        let origin = world + n * 0.02;
        let projection = frame.view_proj * frame.inv_view;
        let spread = 1.0 / max(1.0,abs(projection[1].y)*frame.viewport.y);
        var ray = rt_ray(origin,r,1e30,RT_GEOMETRY_MASK);
        ray.cone_width = abs((frame.view*vec4f(world,1.0)).z)*spread;
        ray.cone_spread = spread;
        let triangle = trace_surface(ray);
        if (triangle.t > 0.0) {
            // A screen-space miss is not evidence that the triangle is visible
            // to the camera. Shade the actual hit, never an unrelated pixel.
            reflection = rt_direct_light(triangle,origin+r*triangle.t);
        }
    } else if (trace_enabled && (!SSR_VNDF || valid_dir)) {
        let hit = hit_proxies(world + n * 0.02, r);
        if (hit.t > 0.0) {
            // Точка попадания — от СМЕЩЁННОГО начала луча (n·0.02 против acne).
            let hit_point = world + n * 0.02 + r * hit.t;
            let clip = frame.view_proj * vec4f(hit_point, 1.0);
            if (clip.w > 0.0) {
                let hc = clip.xy / clip.w;
                let h_uv = vec2f(hc.x * 0.5 + 0.5, 0.5 - hc.y * 0.5);
                if (h_uv.x >= 0.0 && h_uv.x <= 1.0 && h_uv.y >= 0.0 && h_uv.y <= 1.0) {
                    let radiance = textureSampleLevel(scene, linear_sampler, h_uv, 0.0).rgb;
                    reflection = radiance * edge_fade(h_uv, 6.0);
                } else {
                    reflection = proxy_direct_light(hit, hit_point);
                }
            } else {
                reflection = proxy_direct_light(hit, hit_point);
            }
        }
    }

    // Френель Шлика по углу взгляда.
    let cos_theta = clamp(dot(n, v), 0.0, 1.0);
    let fresnel = fresnel_schlick(cos_theta, f0);

    let base = textureLoad(scene, vec2i(pix), 0).rgb;
    let result = base + reflection * fresnel;
    textureStore(reflect_out, vec2i(pix), vec4f(result, 1.0));
}
