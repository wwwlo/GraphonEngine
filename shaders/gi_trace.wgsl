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
#import "proxy_shading.wgsl"
#import "triangle_query.wgsl"
#import "probes.wgsl"
#import "gi_sh_mrt.wgsl"
#import "gi_sh_sampling.wgsl"

// Огни и прокси-шейдинг (ProxyHit/hit_proxies/proxy_direct_light) живут в
// proxy_shading.wgsl — общий модуль с SSR-фолбэком (план отражений Этап 3).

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
fn march_screen(p_view: vec3f, dir_view: vec3f, max_distance: f32) -> TraceHit {
    var hit: TraceHit;
    hit.uv = vec2f(-1.0);
    hit.dist = 0.0;
    hit.source = HIT_SKY;

    var prev_pos = p_view;
    var prev_t = 0.0;
    for (var i = 1u; i <= MARCH_STEPS; i++) {
        let t = max_distance * f32(i * i) / f32(MARCH_STEPS * MARCH_STEPS);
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
fn hemisphere_random(p_view: vec3f) -> vec2f {
    let world = (frame.inv_view * vec4f(p_view, 1.0)).xyz;
    let u1 = hash12(vec2f(
        dot(world, vec3f(0.9873, 0.1618, 0.5492)),
        dot(world, vec3f(0.3998, 0.8341, 0.2743)),
    ) + vec2f(frame.params.x * 7.0, -frame.params.x * 13.0));
    let u2 = hash12(vec2f(
        dot(world, vec3f(0.3998, 0.8341, 0.2743)),
        dot(world, vec3f(0.9873, 0.1618, 0.5492)),
    ) + vec2f(frame.params.x * 3.0, frame.params.x * 5.0));
    return vec2f(u1, u2);
}

fn hemisphere_direction(n_world: vec3f, p_view: vec3f) -> vec3f {
    let u = hemisphere_random(p_view);
    let r = sqrt(u.x);
    let phi = 6.2831853 * u.y + 2.399963 * frame.params.x;
    let up = select(vec3f(0.0, 0.0, 1.0), vec3f(1.0, 0.0, 0.0), abs(n_world.z) > 0.9);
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
fn accumulate_gi(uv: vec2f, fresh: vec3f) -> vec4f {
    if frame.gi_accum.x < 0.5 || frame.gi_accum.y > 0.5 {
        return vec4f(fresh, 1.0);
    }
    let dims = vec2f(textureDimensions(gi_hist));
    let pix = clamp(vec2i(uv * dims), vec2i(0), vec2i(dims) - vec2i(1));
    let prev = textureLoad(gi_hist, pix, 0);
    // Never use poisoned history, even with a nominal blend weight of zero.
    if !(prev.w >= 1.0 && prev.w <= 32.0 && all(abs(prev.rgb) <= vec3f(65504.0))) {
        return vec4f(fresh, 1.0);
    }
    let n = min(prev.w + 1.0, 32.0);
    return vec4f(mix(prev.rgb, fresh, 1.0 / n), n);
}

// === Прокси-ветка: светопередача — зеркало pathtrace.wgsl (webray) ==========
// Попадание и его подсветка (ProxyHit, hit_proxies, proxy_direct_light) —
// в proxy_shading.wgsl: общий модуль с SSR-фолбэком, паритет с pathtrace
// держит он.

// Дебаг gi_proxy: рендер ПРОКСИ-сцены камерными лучами — сферы и k-OBB
// инстансов (плоскость-земля — такой же k-OBB), ровно те объёмы, что видит
// трассировка GI/PT. Цвет — материал прокси, яркость дробится по id (коробки
// одного инстанса различимы), затенение — lambert с фиксированным «солнцем»,
// дальние объёмы растворяются в небе (читаемость масштаба).
fn proxy_scene_viz(uv: vec2f, mode:i32) -> vec3f {
    // Ортокамера: лучи параллельны — начало из near-точки пикселя, а не
    // из позиции камеры (перспективу оставляем ровно как была).
    let ro = select(
        frame.camera_pos.xyz,
        world_pos(uv, 0.0),
        frame.gi_accum.w > 0.5,
    );
    let rd = normalize((frame.inv_view * vec4f(frustum_ray_view(uv), 0.0)).xyz);
    let sky = sky_radiance(rd, 0.0) * 0.35;
    if (mode==65 || mode==66) {
        let t=rt_debug_bounds(rt_ray(ro,rd,1e30,RT_GEOMETRY_MASK),mode==66);
        return select(vec3f(0.015),select(vec3f(0.15,0.85,1.0),vec3f(1.0,0.65,0.12),mode==66)*mix(1.0,0.35,clamp(t/80.0,0.0,1.0)),t>=0.0);
    }
    if (mode>=62 && mode<=64) {
        if (!rt_enabled()) {return vec3f(0.0);}
        let hit=rt_trace_impl(rt_ray(ro,rd,1e30,RT_GEOMETRY_MASK),false,true);
        let count=hit.traversal[u32(mode-62)];
        let heat=clamp(log2(1.0+f32(count))/10.0,0.0,1.0);
        return mix(mix(vec3f(0.02,0.04,0.12),vec3f(0.05,0.8,0.6),min(heat*2.0,1.0)),vec3f(1.0,0.08,0.02),max(0.0,heat*2.0-1.0));
    }
    if (rt_enabled()) {
        let hit=trace_surface(rt_ray(ro,rd,1e30,RT_GEOMETRY_MASK));
        if (hit.t<=0.0) { return sky; }
        // Stable primitive/object debug colors; actual geometry and normals.
        let id=hit.object_id.x ^ (hit.object_id.y*1664525u) ^ (hit.primitive*1013904223u);
        let hue=fract(vec3f(f32(id & 65535u))*vec3f(0.618034,0.381966,0.754878));
        return mix(0.3*hit.albedo+0.4*hue+0.3*(hit.normal*0.5+0.5),sky,clamp(hit.t/80.0,0.0,0.85));
    }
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

// Прямая подсветка точки прокси-попадания (proxy_direct_light) — в
// proxy_shading.wgsl; здесь только визуализации для дебаг-режимов.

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

struct GiRayResult {
    hit: TraceHit,
    radiance: vec3f,
}

// Shared screen -> BVH proxy -> sky transport, used by both trace variants.
fn trace_gi_ray(p_view: vec3f, n_world: vec3f, dir: vec3f) -> GiRayResult {
    let dir_view = normalize((frame.view * vec4f(dir, 0.0)).xyz);

    // Экранный марш; промах — физическая подсветка прокси-попадания
    // (зеркало pathtrace.wgsl), и только полный промах — небо.
    let max_distance = select(RAY_MAX, frame.normals.z, frame.output.w > 0.5);
    var hit = march_screen(p_view, dir_view, max_distance);
    if (hit.uv.x >= 0.0) {
        hit.source = HIT_SCREEN;
        let radiance = textureSampleLevel(scene, linear_sampler, hit.uv, 0).rgb
            * edge_fade(hit.uv, EDGE_FADE);
        return GiRayResult(hit, radiance);
    }
    let ro = (frame.inv_view * vec4f(p_view, 1.0)).xyz + n_world * 0.01;
    let rd = normalize((frame.inv_view * vec4f(dir_view, 0.0)).xyz);
    // Prune distant BVH nodes BEFORE resolving normals/materials. RGB retains
    // its original unbounded fallback; the SH path uses its trace range.
    if (rt_enabled()) {
        var ray = rt_ray(ro, rd, select(1e30, max_distance, frame.output.w > 0.5), RT_GEOMETRY_MASK);
        let projection=frame.view_proj*frame.inv_view;
        // A primary pixel cone transported into the secondary ray.
        ray.cone_spread=1.0/max(1.0,abs(projection[1].y)*frame.viewport.y);
        ray.cone_width=abs(p_view.z)*ray.cone_spread;
        let triangle = trace_surface(ray);
        if (triangle.t > 0.0) {
            hit.source = HIT_PROXY;
            hit.dist = triangle.t;
            return GiRayResult(hit, rt_direct_light(triangle, ro + rd * triangle.t));
        }
        return GiRayResult(hit, sky_radiance(dir, 0.0));
    }
    let proxy = hit_proxies_bounded(ro, rd, select(1e30, max_distance, frame.output.w > 0.5));
    if proxy.t > 0.0 {
        hit.source = HIT_PROXY;
        hit.dist = proxy.t;
        return GiRayResult(hit, proxy_direct_light(proxy, ro + rd * proxy.t));
    }
    // Sky transport is evaluated only on actual misses.
    return GiRayResult(hit, sky_radiance(dir, 0.0));
}

@fragment
fn fs_gi_trace(in: VsOut) -> @location(0) vec4f {
    let full_uv = in.uv;
    let mode = i32(frame.params.y + 0.5);
    // gi_proxy: прокси-сцена камерными лучами вместо поверхностного GI;
    // w = 0 — в историю не попадает (как прочие viz-режимы). Ветка ДО
    // раннего выхода на небе: глубина фона 1.0, иначе коробки не
    // рисовались бы по небу.
    if (mode == 43 || (mode>=62 && mode<=66)) {
        return vec4f(proxy_scene_viz(full_uv,mode), 0.0);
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
        return accumulate_gi(full_uv, out_probe);
    }

    let dir = hemisphere_direction(n_world, p_view);
    if mode == 13 { return vec4f(0.5 + 0.5 * dir, 0.0); }
    let ray = trace_gi_ray(p_view, n_world, dir);
    let hit = ray.hit;
    let raw_radiance = ray.radiance;

    // Расширенный дебаг: визуализация вместо радианса (w = 0 — в историю
    // не попадает; смена debug-вью в любом случае меняет ключ сброса).
    if (mode == 12) {
        return vec4f(hit_viz(hit), 0.0);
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
    return accumulate_gi(full_uv, out);
}

// Directional stage 3: sample a geometric hemisphere reconstructed from
// depth, rather than a normal-map-perturbed hemisphere. Choose the closer
// depth neighbour on each axis; reject background and discontinuities.
struct GiDepthDelta {
    delta: vec3f,
    valid: bool,
}

fn gi_depth_delta(pixel: vec2i, offset: vec2i, center: vec3f, dims: vec2i) -> GiDepthDelta {
    let p = pixel + offset;
    if any(p < vec2i(0)) || any(p >= dims) {
        return GiDepthDelta(vec3f(0.0), false);
    }
    let depth = textureLoad(g_depth, p, 0);
    if depth >= 1.0 {
        return GiDepthDelta(vec3f(0.0), false);
    }
    let uv = (vec2f(p) + 0.5) / vec2f(dims);
    let delta = view_pos(uv, depth) - center;
    let valid = all(abs(delta) < vec3f(1.0e20))
        && abs(delta.z) <= max(0.02, abs(center.z) * 0.1);
    return GiDepthDelta(delta, valid);
}

fn gi_depth_axis(pixel: vec2i, axis: vec2i, center: vec3f, dims: vec2i) -> GiDepthDelta {
    let a = gi_depth_delta(pixel, axis, center, dims);
    let b = gi_depth_delta(pixel, -axis, center, dims);
    if a.valid && (!b.valid || abs(a.delta.z) <= abs(b.delta.z)) {
        return a;
    }
    return GiDepthDelta(-b.delta, b.valid);
}

fn gi_geometric_normal(pixel: vec2i, center: vec3f, dims: vec2i, shading: vec3f) -> vec3f {
    let dx = gi_depth_axis(pixel, vec2i(1, 0), center, dims);
    let dy = gi_depth_axis(pixel, vec2i(0, 1), center, dims);
    let normal = cross(dx.delta, dy.delta);
    let norm2 = dot(normal, normal);
    if !dx.valid || !dy.valid || !(norm2 > 1e-20 && norm2 < 1e30) {
        return shading;
    }
    let world = normalize((frame.inv_view * vec4f(normal * inverseSqrt(norm2), 0.0)).xyz);
    return select(world, -world, dot(world, shading) < 0.0);
}

// A fifth output keeps existing RGB readers alive without a second ray or
// SH truncation in the compatibility path. The four SH outputs are raw
// single-sample cosine-convolved E coefficients, not temporal averages.
struct GiDirectionalTraceOut {
    @location(0) l00: vec4f,
    @location(1) l1_y: vec4f,
    @location(2) l1_z: vec4f,
    @location(3) l1_x: vec4f,
    @location(4) rgb: vec4f,
}

@fragment
fn fs_gi_trace_directional(in: VsOut) -> GiDirectionalTraceOut {
    var result: GiDirectionalTraceOut;
    if frame.post.z < 0.5 || frame.gi_accum.z > 0.5 {
        return result;
    }
    let dims = vec2i(textureDimensions(g_depth));
    let pixel = clamp(vec2i(in.uv * vec2f(dims)), vec2i(0), dims - 1);
    let depth = textureLoad(g_depth, pixel, 0);
    if depth >= 1.0 {
        return result;
    }
    let uv = (vec2f(pixel) + 0.5) / vec2f(dims);
    let p_view = view_pos(uv, depth);
    let shading = g1_normal_world(textureLoad(g_normal_rough, pixel, 0));
    if !(all(abs(shading) <= vec3f(1.01)) && all(abs(p_view) < vec3f(1e20))) {
        return result;
    }
    let geometric = gi_geometric_normal(pixel, p_view, dims, shading);
    let u = hemisphere_random(p_view);
    let rays = u32(clamp(frame.normals.y, 1.0, 8.0));
    var sum: ShL1Irradiance;
    var rgb_sum = vec3f(0.0);
    var count = 0.0;
    for (var ray = 0u; ray < rays; ray++) {
        // Cranley-Patterson offsets: ray zero preserves the old sample,
        // other rays cover distinct points of the same mixture PDF.
        let random = fract(u + f32(ray) * vec2f(0.754877666, 0.569840296));
        let sample = gi_sh_hemisphere(geometric, random.x, 6.2831853 * random.y + 2.399963 * frame.params.x);
        if !(sample.pdf > 0.0 && all(abs(sample.direction) <= vec3f(1.01))) { continue; }
        let traced = trace_gi_ray(p_view, geometric, sample.direction);
        if !all(abs(traced.radiance) < vec3f(1.0e30)) { continue; }
        let radiance = knee(max(traced.radiance, vec3f(0.0)));
        let projected = sh_l1_convolve_cosine(sh_l1_project(radiance, sample.direction, sample.pdf));
        for (var band = 0u; band < 4u; band++) { sum.coeff[band] += projected.coeff[band]; }
        rgb_sum += radiance * (max(dot(shading, sample.direction), 0.0) / (SH_PI * sample.pdf));
        count += 1.0;
    }
    if count == 0.0 { return result; }
    for (var band = 0u; band < 4u; band++) { sum.coeff[band] /= count; }
    let packed = gi_sh_pack(sum, count, 1.0);
    result.l00 = packed.l00;
    result.l1_y = packed.l1_y;
    result.l1_z = packed.l1_z;
    result.l1_x = packed.l1_x;
    result.rgb = accumulate_gi(in.uv, rgb_sum / count);
    return result;
}
