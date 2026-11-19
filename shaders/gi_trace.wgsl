// SSRTGI «полный картофель» (Tiny Glade; рефакторинг 2026-09). 1 косинус-луч
// на тексель ¼-разрешения, мапч по глубине с бисекцией и честной толщиной
// (band ≥ шаг марша — стены между сэмплами не проскакивают); лестницы
// depth-квантования отсеиваются парой point+bilinear (приём из гиста автора
// Tiny Glade, raymarch.hlsl). Эталон светопередачи — pathtrace.wgsl (webray):
// попадание в экран — радианс LightBuffer (прямой свет + emissive); промах —
// физическая подсветка точки прокси-попадания (NEE солнца/огней + ambient,
// то же direct_light, что в pathtrace.wgsl) — перепроецирование прокси-хита
// в экран брало радианс ЧУЖОГО пикселя (штрихи и соль-перец в gi_scene);
// далее процедурное небо в полную силу градиента (без диска солнца: 24×-пик
// даёт светлячки при 1 сэмпле; диск солнца в GI не нужен — прямое солнце
// уже в LightBuffer).
// Зерно шума привязано к МИРУ (экранный pix заставлял шум ползти по
// поверхности при движении камеры), фаза вращается золотым углом — дожимает TAA.
//
// Расширенный дебаг (mode 12–14 пишут визуализацию прямо в ¼-таргет, composite
// показывает как есть; 15/16 пишет gi_apply на полном кадре):
//   12 gi_hits     — класс попадания (зелёный = экран, синий = прокси,
//   43 gi_proxy    — прокси-сцена камерными лучами (k-OBB объёмы),
//                    красный = небо) и дистанция до него;
//   13 gi_rays     — направления косинус-лучей как нормали (базис/шум);
//   14 gi_scene    — сырой радианс попадания (Рейнхард) — светлячки и экранность;
//   15 gi_indirect — вклад GI изолированно (полное разрешение, ×2);
//   16 gi_raw      — то же без 3×3-фильтра апсемпла (что даёт фильтр).
// Нумерация — из debug_view.rs (DebugView::mode).

#import "common.wgsl"
#import "proxies.wgsl"
#import "probes.wgsl"

// Огни — та же uniform-раскладка, что в light.wgsl/pathtrace.wgsl (bgl_frame).
@group(0) @binding(1) var<uniform> point_lights: array<PointLight, 32>;

@group(1) @binding(0) var scene: texture_2d<f32>;      // reflect (сцена + SSR)
@group(1) @binding(1) var g_depth: texture_depth_2d;
@group(1) @binding(2) var g_normal_rough: texture_2d<f32>;
@group(1) @binding(3) var linear_sampler: sampler;
// Временнóй накопитель SSRTGI: копия gi прошлого кадра (после пасса её
// обновляет copy gi → gi_hist), rgb = среднее, w = счётчик кадров.
@group(1) @binding(4) var gi_hist: texture_2d<f32>;
// proxies (storage, read) объявлен в proxies.wgsl на group(1) binding(9).

// === Настройка марша и радианса =============================================

const MARCH_STEPS = 14u;
const BISECTION_STEPS = 4u;
// t(i) = RAY_STEP0·i²: плотно у приёмника, редко вдаль (экспонента марша ≈ 2,
// как linear_march_exponent в raymarch.hlsl).
const RAY_STEP0 = 0.08;
const RAY_MAX = RAY_STEP0 * f32(MARCH_STEPS * MARCH_STEPS); // ~15.7 м
// Толщина поверхности: база + полный шаг (правило thickness ≥ len/steps —
// иначе пересечение между сэмплами отбрасывается, и луч протекает сквозь
// дальнюю тонкую геометрию).
const RAY_THICKNESS = 0.25;
// Мягкое колено радианса: ниже KNEE_START — линейно (контраст тень/свет
// живёт), выше — экспоненциальное сжатие к KNEE_CEILING (светлячки гаснут).
// Старт выше прямосолнечной яркости (~2.4 при sun=8, albedo 0.85) — основной
// транспорт (солнце/небо/огни до ~6) идёт без искажений, режется лишь хвост.
const KNEE_START = 2.5;
const KNEE_CEILING = 6.0;
// Затухание сэмплов у краёв экрана.
const EDGE_FADE = 5.0;

// Класс попадания: TraceHit.source и палитра дебага gi_hits.
const HIT_SKY = 0u;
const HIT_SCREEN = 1u;
const HIT_PROXY = 2u;

struct TraceHit {
    uv: vec2f,   // экранная точка попадания; x < 0 — промах
    dist: f32,   // длина луча до попадания, view-метры
    source: u32, // HIT_*
}

// Глубина в текстурных uv с клампом к валидному текселю (uv на границе даёт
// индекс ровно на dims). Небо (depth = 1) — не поверхность, проверяется отдельно.
fn surface_depth(uv: vec2f) -> f32 {
    let dims = vec2f(textureDimensions(g_depth));
    let pix = clamp(vec2i(uv * dims), vec2i(0), vec2i(dims) - vec2i(1));
    return textureLoad(g_depth, pix, 0);
}

// view-z поверхности в uv (отрицательное: камера смотрит вдоль −Z).
fn surface_view_z(uv: vec2f) -> f32 {
    return -linear_depth(surface_depth(uv));
}

// Лестницы depth-квантования: на наклонных плоскостях point-сэмпл считает
// за поверхностью ступеньку пиксельной сетки. Хит засчитывается только когда
// луч ниже ОБЕИХ поверхностей — point и билинейной (raymarch.hlsl).
fn ray_below_both_surfaces(uv: vec2f, ray_z: f32) -> bool {
    if (ray_z >= surface_view_z(uv)) {
        return false; // point-сэмпл: луч перед поверхностью
    }
    // Билинейная глубина: 4 загрузки вручную (depth-текстуру не отфильтровать).
    let dims = vec2f(textureDimensions(g_depth));
    let c = uv * dims - vec2f(0.5);
    let base = vec2i(floor(c));
    let f = c - floor(c);
    var z_sum = 0.0;
    var w_sum = 0.0;
    for (var iy = 0; iy < 2; iy++) {
        for (var ix = 0; ix < 2; ix++) {
            let pix = clamp(base + vec2i(ix, iy), vec2i(0), vec2i(dims) - vec2i(1));
            let d = textureLoad(g_depth, pix, 0);
            if (d >= 1.0) {
                continue; // небо в кваде — не поверхность
            }
            let wx = select(1.0 - f.x, f.x, ix == 1);
            let wy = select(1.0 - f.y, f.y, iy == 1);
            z_sum += -linear_depth(d) * wx * wy;
            w_sum += wx * wy;
        }
    }
    if (w_sum == 0.0) {
        return true; // квад целиком в небе — верим point-сэмплу
    }
    return ray_z < z_sum / w_sum;
}

// Экранный марш: состояние «перед/за поверхностью», пересечение только
// спереди-назад (ближайший окклюдер), уточнение точки бисекцией.
fn march_screen(p_view: vec3f, dir_view: vec3f) -> TraceHit {
    var hit: TraceHit;
    hit.uv = vec2f(-1.0);
    hit.dist = 0.0;
    hit.source = HIT_SKY;

    var prev_pos = p_view;
    var prev_t = 0.0;
    for (var i = 1u; i <= MARCH_STEPS; i++) {
        let t = RAY_STEP0 * f32(i * i);
        let pos = p_view + dir_view * t;
        let uv = project_to_uv(pos);
        if (any(uv < vec2f(0.0)) || any(uv > vec2f(1.0))) {
            return hit; // луч ушёл за экран — дальше ищут прокси
        }
        let d = surface_depth(uv);
        if (d >= 1.0) {
            prev_pos = pos; // небо — луч над сценой
            prev_t = t;
            continue;
        }
        let surf_z = view_pos(uv, d).z;
        let step_len = t - prev_t;
        let band = RAY_THICKNESS + step_len;
        let crossed = prev_pos.z >= surf_z && pos.z < surf_z && surf_z - pos.z < band;
        if (crossed && ray_below_both_surfaces(uv, pos.z)) {
            // Бисекция: lo — перед поверхностью, hi — за.
            var lo = prev_t;
            var hi = t;
            for (var b = 0u; b < BISECTION_STEPS; b++) {
                let mid_t = 0.5 * (lo + hi);
                let mid = p_view + dir_view * mid_t;
                let mid_uv = project_to_uv(mid);
                let mid_d = surface_depth(mid_uv);
                if (mid_d < 1.0 && mid.z < view_pos(mid_uv, mid_d).z) {
                    hi = mid_t;
                } else {
                    lo = mid_t;
                }
            }
            hit.uv = project_to_uv(p_view + dir_view * hi);
            hit.dist = hi;
            hit.source = HIT_SCREEN;
            return hit;
        }
        prev_pos = pos;
        prev_t = t;
    }
    return hit;
}

// Косинус-семплинг полусферы вокруг нормали. Зерно — от МИРОВОЙ позиции
// (те же плоскости, что в SSAO), фаза вращается золотым углом со временем —
// TAA усредняет.
fn hemisphere_direction(n_world: vec3f, p_view: vec3f) -> vec3f {
    let world = (frame.inv_view * vec4f(p_view, 1.0)).xyz;
    let u1 = hash12(vec2f(
        dot(world, vec3f(0.9873, 0.1618, 0.5492)),
        dot(world, vec3f(0.3998, 0.8341, 0.2743)),
    ) + vec2f(frame.params.x * 7.0, -frame.params.x * 13.0));
    let u2 = hash12(vec2f(
        dot(world, vec3f(0.3998, 0.8341, 0.2743)),
        dot(world, vec3f(0.9873, 0.1618, 0.5492)),
    ) + vec2f(frame.params.x * 3.0, frame.params.x * 5.0));
    let r = sqrt(u1);
    let phi = 6.2831853 * u2 + 2.399963 * frame.params.x;
    let up = select(vec3f(0.0, 0.0, 1.0), vec3f(1.0, 0.0, 0.0), abs(n_world.y) > 0.9);
    let tangent = normalize(cross(up, n_world));
    let bitangent = cross(n_world, tangent);
    return normalize(
        tangent * (cos(phi) * r) + bitangent * (sin(phi) * r) + n_world * sqrt(max(0.0, 1.0 - r * r))
    );
}

// Мягкое колено (одна компонента).
fn knee1(x: f32) -> f32 {
    if (x <= KNEE_START) {
        return x;
    }
    let span = KNEE_CEILING - KNEE_START;
    return KNEE_START + span * (1.0 - exp(-(x - KNEE_START) / span));
}

fn knee(color: vec3f) -> vec3f {
    return vec3f(knee1(color.r), knee1(color.g), knee1(color.b));
}

// Временнóе накопление (frame.gi_accum): инкрементальное среднее свежего
// сэмпла с историей прошлых кадров. Направление луча вращается золотым
// углом (hemisphere_direction) — каждый кадр даёт независимый 1-spp, и
// среднее по статичной сцене сходится к чистому GI, разгружая TAA.
// Ключ сброса на CPU (gi_accum.y): камера, сцена, режим GI, дебаг-вью.
fn accumulate_gi(uv: vec2f, fresh: vec3f) -> vec3f {
    if (frame.gi_accum.x < 0.5) {
        return fresh; // выключено — свежий 1-spp каждый кадр
    }
    let dims = vec2f(textureDimensions(gi_hist));
    let pix = clamp(vec2i(uv * dims), vec2i(0), vec2i(dims) - vec2i(1));
    let prev = textureLoad(gi_hist, pix, 0);
    var n = prev.w;
    // Отравленная 16F-история (Inf/NaN) усреднением не вылечивается.
    let poisoned = any(!(abs(prev.rgb) < vec3f(1.0e30))) || !(abs(prev.w) < 1.0e30);
    if (frame.gi_accum.y > 0.5 || n < 0.5 || poisoned) {
        n = 0.0; // w = 0 в буфере — небо, дебаг-кадр, первый кадр после сброса
    }
    return prev.rgb + (fresh - prev.rgb) / (n + 1.0);
}

// === Прокси-ветка: светопередача — зеркало pathtrace.wgsl (webray) ==========

const PI: f32 = 3.14159265;

struct ProxyHit {
    t: f32,
    n: vec3f,
    albedo: vec3f,
    emissive: vec3f,
    id: u32,
}

// Ближайшее попадание по прокси-сцене (мир); t ≤ 0 — промах. Нормали и
// материалы — те же формулы, что в pathtrace.wgsl, иначе GI расходится
// с эталоном на одних и тех же поверхностях. Прозрачные прокси GI-луч
// не трассирует насквозь (там 1 косинус-луч, не МК): стекло подсвечивается
// как обычная поверхность своим direct_light.
fn hit_proxies(ro: vec3f, rd: vec3f) -> ProxyHit {
    var hit_id: u32;
    let t = proxy_trace_id(ro, rd, &hit_id);
    if (t < 0.0) {
        return ProxyHit(-1.0, vec3f(0.0), vec3f(0.0), vec3f(0.0), 0u);
    }
    let p = ro + rd * t;

    let header = proxies[0];
    let num_spheres = u32(header.x);
    let mat = proxy_material(hit_id);
    if (hit_id < num_spheres) {
        let sph = proxies[1u + hit_id];
        var n = (p - sph.xyz) / sph.w;
        if (dot(n, rd) > 0.0) {
            n = -n;
        }
        return ProxyHit(t, n, mat.albedo_metal.rgb, mat.emissive.rgb, hit_id);
    }

    // OBB: нормаль — локальная ось входа (доминанта локальной точки).
    let num_boxes = u32(header.y);
    let base = 1u + num_spheres + hit_id * 4u;
    let inv = mat4x4<f32>(proxies[base], proxies[base + 1u], proxies[base + 2u], proxies[base + 3u]);
    let lp = (inv * vec4f(p, 1.0)).xyz;
    var axis = 0u;
    var val = abs(lp.x);
    if (abs(lp.y) > val) { axis = 1u; val = abs(lp.y); }
    if (abs(lp.z) > val) { axis = 2u; val = abs(lp.z); }
    let axis_comp = select(lp.x, select(lp.y, lp.z, axis == 2u), axis == 1u);
    let sgn = select(-1.0, 1.0, axis_comp > 0.0);
    var nl = vec3f(0.0);
    if (axis == 0u) { nl.x = sgn; }
    if (axis == 1u) { nl.y = sgn; }
    if (axis == 2u) { nl.z = sgn; }
    var n = normalize((transpose(inv) * vec4f(nl, 0.0)).xyz);
    if (dot(n, rd) > 0.0) {
        n = -n;
    }
    return ProxyHit(t, n, mat.albedo_metal.rgb, mat.emissive.rgb, hit_id);
}

// Дебаг gi_proxy: рендер ПРОКСИ-сцены камерными лучами — сферы и k-OBB
// инстансов (плоскость-земля — такой же k-OBB), ровно те объёмы, что видит
// трассировка GI/PT. Цвет — материал прокси, яркость дробится по id (коробки
// одного инстанса различимы), затенение — lambert с фиксированным «солнцем»,
// дальние объёмы растворяются в небе (читаемость масштаба).
fn proxy_scene_viz(uv: vec2f) -> vec3f {
    // Ортокамера: лучи параллельны — начало из near-точки пикселя, а не
    // из позиции камеры (перспективу оставляем ровно как была).
    let ro = select(
        frame.camera_pos.xyz,
        world_pos(uv, 0.0),
        frame.gi_accum.w > 0.5,
    );
    let rd = normalize((frame.inv_view * vec4f(frustum_ray_view(uv), 0.0)).xyz);
    let sky = sky_radiance(rd, 0.0) * 0.35;
    let hit = hit_proxies(ro, rd);
    if (hit.t <= 0.0) {
        return sky;
    }
    let jitter = 0.55 + 0.45 * fract(f32(hit.id) * 0.618034);
    let base = hit.albedo * jitter + hit.emissive;
    let l = normalize(vec3f(0.5, 0.8, 0.3));
    let lam = 0.3 + 0.7 * max(dot(hit.n, l), 0.0);
    return mix(base * lam, sky, clamp(hit.t / 80.0, 0.0, 0.85));
}

// Прямая подсветка точки прокси-попадания: emissive + NEE солнца + NEE огней +
// полусферный ambient — построчно то же direct_light, что в pathtrace.wgsl
// (константы ambient — эталон pathtrace.rs, не frame).
fn proxy_direct_light(hit: ProxyHit, surface: vec3f) -> vec3f {
    var result = hit.emissive;

    let n = hit.n;
    let shadow_origin = surface + n * 0.01;

    if (frame.sun_dir.w > 0.0) {
        let l = normalize(frame.sun_dir.xyz);
        if (!proxy_visible(shadow_origin, l, 1e30)) {
            let ndotl = max(dot(n, l), 0.0);
            result += (hit.albedo / PI) * frame.sun_color.rgb * frame.sun_dir.w * ndotl;
        }
    }

    let num_lights = u32(frame.params.w + 0.5);
    for (var j = 0u; j < num_lights; j++) {
        let pl = point_lights[j];
        let to_light = pl.pos_radius.xyz - surface;
        let dist = length(to_light);
        let r = pl.pos_radius.w;
        if (dist >= r) {
            continue;
        }
        let l = to_light / dist;
        let ndotl = max(dot(n, l), 0.0);
        if (ndotl <= 0.0) {
            continue;
        }
        if (!proxy_visible(shadow_origin, l, dist)) {
            continue;
        }
        result += (hit.albedo / PI) * ndotl * pl.color.rgb
            * point_light_falloff(dist, r) * spot_factor(pl, l);
    }

    let hemi = mix(
        vec3f(0.32, 0.26, 0.20) * 0.08,
        vec3f(0.34, 0.46, 0.66) * 0.12,
        n.y * 0.5 + 0.5,
    );
    result += hemi * hit.albedo;
    return result;
}

// Дебаг gi_hits: зелёный — экранное попадание, синий — прокси, красный —
// небо; к дальним тон светлее (тепловая полоса по дистанции).
fn hit_viz(hit: TraceHit) -> vec3f {
    let heat = clamp(hit.dist / RAY_MAX, 0.0, 1.0);
    if (hit.source == HIT_SCREEN) {
        return mix(vec3f(0.1, 1.0, 0.2), vec3f(0.95, 0.95, 0.15), heat);
    }
    if (hit.source == HIT_PROXY) {
        return mix(vec3f(0.15, 0.35, 1.0), vec3f(0.55, 0.9, 1.0), heat);
    }
    return vec3f(0.3, 0.05, 0.05);
}

@fragment
fn fs_gi_trace(in: VsOut) -> @location(0) vec4f {
    let full_uv = in.uv;
    let mode = i32(frame.params.y + 0.5);
    // gi_proxy: прокси-сцена камерными лучами вместо поверхностного GI;
    // w = 0 — в историю не попадает (как прочие viz-режимы). Ветка ДО
    // раннего выхода на небе: глубина фона 1.0, иначе коробки не
    // рисовались бы по небу.
    if (mode == 43) {
        return vec4f(proxy_scene_viz(full_uv), 0.0);
    }
    // Ранний выход при выключенном GI (frame.post.z = 0 — тогл «GI: выкл»
    // или webray-непрямое вместо SSRTGI): весь марч ниже стоил ~7.5 мс GPU,
    // а вклад всё равно множится на 0 в gi_apply. Прочие читатели буфера —
    // только дебаг-вью 11–14 (composite показывает gi как есть) — марч
    // сохраняют. Возврат в истории не копится: ключ сброса gi_scene_key
    // включает gi_enabled.
    if (frame.post.z < 0.5 && (mode < 11 || mode > 14)) {
        return vec4f(0.0);
    }
    let depth = surface_depth(full_uv);
    if (depth >= 1.0) {
        return vec4f(0.0); // небо GI не получает
    }

    let n_world = g1_normal_world(textureSampleLevel(g_normal_rough, linear_sampler, full_uv, 0));
    let p_view = view_pos(full_uv, depth);

    // Режим ProbeVolume (APV этап 1): запечённый иррадианс объёма проб
    // вместо экранного марша — тот же путь накопления/фильтра gi_apply.
    // Снаружи объёма вклад нулевой (запечённый GI покрывает бокс сетки).
    if (frame.gi_accum.z > 0.5) {
        let world = (frame.inv_view * vec4f(p_view, 1.0)).xyz;
        var out_probe = knee(probe_irradiance(world, n_world));
        if (any(!(abs(out_probe) < vec3f(1.0e30)))) {
            return vec4f(0.0);
        }
        return vec4f(accumulate_gi(full_uv, out_probe), 1.0);
    }

    let dir = hemisphere_direction(n_world, p_view);
    let dir_view = normalize((frame.view * vec4f(dir, 0.0)).xyz);

    // Экранный марш; промах — физическая подсветка прокси-попадания
    // (зеркало pathtrace.wgsl), и только полный промах — небо.
    var hit = march_screen(p_view, dir_view);
    var raw_radiance = sky_radiance(dir, 0.0);
    if (hit.uv.x >= 0.0) {
        hit.source = HIT_SCREEN;
        raw_radiance = textureSampleLevel(scene, linear_sampler, hit.uv, 0).rgb
            * edge_fade(hit.uv, EDGE_FADE);
    } else {
        let ro = (frame.inv_view * vec4f(p_view, 1.0)).xyz + n_world * 0.01;
        let rd = normalize((frame.inv_view * vec4f(dir_view, 0.0)).xyz);
        let proxy = hit_proxies(ro, rd);
        if (proxy.t > 0.0) {
            hit.source = HIT_PROXY;
            hit.dist = proxy.t;
            raw_radiance = proxy_direct_light(proxy, ro + rd * proxy.t);
        }
    }

    // Расширенный дебаг: визуализация вместо радианса (w = 0 — в историю
    // не попадает; смена debug-вью в любом случае меняет ключ сброса).
    if (mode == 12) {
        return vec4f(hit_viz(hit), 0.0);
    }
    if (mode == 13) {
        return vec4f(0.5 + 0.5 * dir, 0.0);
    }
    if (mode == 14) {
        return vec4f(raw_radiance / (vec3f(1.0) + raw_radiance), 0.0); // Рейнхард-превью
    }

    // Ограждение от битых лучей (экранный марш за камерой даёт вырожденные
    // uv; случайные лучи в точной плоскости w=0 — NaN при проекции):
    // NaN/Inf в ¼-буфере протекает через gi_apply → туман → TAA (история
    // хранит их вечно), а блум раздувает пиксель в чёрный блок. w = 0
    // помечает кадр невалидным — накопление на следующем кадре сбрасывается.
    var out = knee(raw_radiance);
    if (any(!(abs(out) < vec3f(1.0e30)))) {
        return vec4f(0.0);
    }
    return vec4f(accumulate_gi(full_uv, out), 1.0);
}
