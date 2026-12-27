#import "sky_selected.wgsl"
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
// Направления GI выбираются из отдельного spatiotemporal blue-noise
// атласа RG8 128x128x64 по GI-текселю и frame index; TAA/SH temporal
// усредняют выборки без пространственных полос float-хэша.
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
#import "ssrtgi_world_miss.wgsl"
#import "world_cascade.wgsl"
#import "ambient_cube_lookup.wgsl"
@group(1) @binding(13) var<storage,read> gi_world: WsTable;
override GI_WORLD_CASCADE: bool = false;
var<private> audit_world: vec4u;
var<private> audit_world_coverage: vec4u;
var<private> audit_world_verify: vec4u;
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
@group(1) @binding(12) var gi_stbn: texture_2d_array<f32>;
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
const HIT_UNKNOWN = 3u; // invalid world query, not sky and not a temporal sample

struct TraceHit {
    uv: vec2f,   // экранная точка попадания; x < 0 — промах
    dist: f32,   // длина луча до попадания, view-метры
    source: u32, // HIT_*
}

// Глубина в текстурных uv с клампом к валидному текселю (uv на границе даёт
// индекс ровно на dims). Небо (depth = 1) — не поверхность, проверяется отдельно.
// Only page 4 uses these per-fragment audit counters.
var<private> audit_screen_steps: vec2u;
// Diagnostic variants only, per fragment. Counters span every requested sample, not only ray 0.
var<private> audit_ssrtgi_routes:vec4u;
var<private> audit_ssrtgi_outcomes:vec3u;
fn ssrtgi_sample_output(value:vec4f)->vec4f {
    if PT_AUDIT_PAGE == 10u { return vec4f(audit_ssrtgi_routes); }
    if PT_AUDIT_PAGE == 11u { return vec4f(vec3f(audit_ssrtgi_outcomes),f32(pt_audit_rays.w)); }
    if PT_AUDIT_PAGE == 13u { return vec4f(f32(audit_ssrtgi_routes.x),f32(audit_ssrtgi_routes.y),f32(audit_ssrtgi_routes.w),0); }
    if PT_AUDIT_PAGE == 12u { return vec4f(f32(pt_audit_rays.z),vec3f(ssrtgi_tile_work())); }
    return value;
}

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
struct GiTraceQuality {
    screen_distance: f32,
    thickness: f32,
    march_steps: u32,
    refinement_steps: u32,
    fallback_distance: f32,
}

fn rgb_trace_quality() -> GiTraceQuality {
    if frame.ssrtgi_filter.z < 0.5 {
        // Legacy ray debug when another GI mode is active.
        return GiTraceQuality(RAY_MAX, RAY_THICKNESS, MARCH_STEPS, BISECTION_STEPS, 1e30);
    }
    let p = frame.ssrtgi_trace;
    return GiTraceQuality(p.x, p.y, u32(p.z), u32(p.w), frame.ssrtgi_quality.y);
}

fn sh_trace_quality() -> GiTraceQuality {
    let directional = frame.output.w > 0.5;
    let distance = select(RAY_MAX, frame.normals.z, directional);
    return GiTraceQuality(distance, RAY_THICKNESS, MARCH_STEPS, BISECTION_STEPS,
                          select(1e30, distance, directional));
}

fn march_screen(p_view: vec3f, dir_view: vec3f, quality: GiTraceQuality) -> TraceHit {
    var hit: TraceHit;
    hit.uv = vec2f(-1.0);
    hit.dist = 0.0;
    hit.source = HIT_SKY;

    var prev_pos = p_view;
    var prev_t = 0.0;
    for (var i = 1u; i <= quality.march_steps; i++) {
        let t = quality.screen_distance * f32(i * i)
            / f32(quality.march_steps * quality.march_steps);
        let pos = p_view + dir_view * t;
        let uv = project_to_uv(pos);
        if (any(uv < vec2f(0.0)) || any(uv > vec2f(1.0))) {
            return hit; // луч ушёл за экран — дальше ищут прокси
        }
        if PT_AUDIT_PAGE == 4u { audit_screen_steps.x++; }
        let d = surface_depth(uv);
        if (d >= 1.0) {
            prev_pos = pos; // небо — луч над сценой
            prev_t = t;
            continue;
        }
        let surf_z = view_pos(uv, d).z;
        let step_len = t - prev_t;
        var band = quality.thickness + step_len;
        var front = prev_pos.z >= surf_z;
        if quality.thickness < RAY_THICKNESS {
            // Restrict penetration relative to step length. Merely adding the
            // slider to a full step would be redundant after the front test.
            band = quality.thickness + step_len * (quality.thickness / RAY_THICKNESS);
        } else if quality.thickness > RAY_THICKNESS && prev_t > 0.0 {
            // A thicker layer permits the previous sample to be just below
            // this depth. Never relax the test for the ray's own origin.
            front = prev_pos.z >= surf_z - (quality.thickness - RAY_THICKNESS);
        }
        let crossed = front && pos.z < surf_z && surf_z - pos.z < band;
        if (crossed && ray_below_both_surfaces(uv, pos.z)) {
            // Бисекция: lo — перед поверхностью, hi — за.
            var lo = prev_t;
            var hi = t;
            for (var b = 0u; b < quality.refinement_steps; b++) {
                if PT_AUDIT_PAGE == 4u { audit_screen_steps.y++; }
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

// GI spatiotemporal blue-noise samples: integer GI texel, 64-frame
// sequence. Sampling the atlas directly avoids world-space float hash
// gradients and the extra time-based phase rotation (which were correlated).
fn hemisphere_random(pixel: vec2u) -> vec2f {
    let cell = vec2i(pixel & vec2u(127u));
    let layer = i32(u32(frame.shadows.y) & 63u);
    let encoded = textureLoad(gi_stbn, cell, layer, 0).rg;
    // UNORM8 represents k/255. Sample bin centers (k+0.5)/256 so
    // neither endpoint is reached, keeping cosine/PDF evaluations finite.
    return (round(encoded * 255.0) + vec2f(0.5)) / 256.0;
}

fn hemisphere_direction(n_world: vec3f, u: vec2f) -> vec3f {
    let r = sqrt(u.x);
    let phi = 6.2831853 * u.y;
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
// сэмпла с историей прошлых кадров. STBN выбирает новый луч каждый кадр, и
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
    let sky = selected_sky_radiance(rd, 0.0) * 0.35;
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
fn hit_viz(hit: TraceHit, screen_distance: f32) -> vec3f {
    if hit.source == HIT_UNKNOWN {return vec3f(1,0,1);}
    let heat = clamp(hit.dist / screen_distance, 0.0, 1.0);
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

fn ssrtgi_screen_light(uv:vec2f)->vec3f {
    return textureSampleLevel(scene,linear_sampler,uv,0).rgb*edge_fade(uv,EDGE_FADE);
}

// Shared screen -> BVH proxy -> sky transport, used by both trace variants.
fn trace_gi_ray(p_view: vec3f, n_world: vec3f, dir: vec3f, quality: GiTraceQuality) -> GiRayResult {
    if PT_AUDIT_PAGE == 10u || PT_AUDIT_PAGE == 13u { audit_ssrtgi_routes.x++; }
    let dir_view = normalize((frame.view * vec4f(dir, 0.0)).xyz);

    // Экранный марш; промах — физическая подсветка прокси-попадания
    // (зеркало pathtrace.wgsl), и только полный промах — небо.
    var hit = march_screen(p_view, dir_view, quality);
    if (hit.uv.x >= 0.0) {
        if PT_AUDIT_PAGE == 10u || PT_AUDIT_PAGE == 13u { audit_ssrtgi_routes.y++; }
        hit.source = HIT_SCREEN;
        let radiance = ssrtgi_screen_light(hit.uv);
        return GiRayResult(hit, radiance);
    }
    if quality.fallback_distance <= 0.0 || (GE_HYBRID_RAY && quality.fallback_distance <= 0.01) {
        if PT_AUDIT_PAGE == 10u || PT_AUDIT_PAGE == 13u { audit_ssrtgi_routes.z++; }
        return GiRayResult(hit, selected_sky_radiance(dir, 0.0));
    }
    let ro = (frame.inv_view * vec4f(p_view, 1.0)).xyz + n_world * 0.01;
    let rd = normalize((frame.inv_view * vec4f(dir_view, 0.0)).xyz);
    // Apply the cutoff BEFORE BVH traversal, normals, and material resolve.
    if (rt_enabled()) {
        var ray = rt_ray(ro, rd, quality.fallback_distance, RT_GEOMETRY_MASK);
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
        return GiRayResult(hit, selected_sky_radiance(dir, 0.0));
    }
    return ssrtgi_world_miss(hit,ro,rd,dir,quality.fallback_distance);
}

// Exact integer transport through RGBA16Float for up to 2^21-1 work items.
fn pack_gi_work(c: vec2u) -> vec4f {
    return vec4f(f32(c.x & 1023u), f32(c.x >> 10u),
                 f32(c.y & 1023u), f32(c.y >> 10u));
}

fn ssrtgi_receiver_cube(in:VsOut,depth:f32,n_world:vec3f)->AcLookup {
    var cube:AcLookup;
    // The downsampled UV often lies exactly BETWEEN full-resolution texels.
    // surface_depth() picks one integer texel. Mixing its depth with the
    // nominal lattice UV moved Cornell receivers 2-7 mm behind their own
    // face (striped rejection). Unproject the actual sample, including jitter.
    let dims=textureDimensions(g_depth);
    let lattice=max(vec2u(ambient.header.w&65535u,ambient.header.w>>16u),vec2u(1));
    let pix=ac_depth_texel(vec2u(in.pos.xy),lattice,dims);
    let sample_depth=textureLoad(g_depth,pix,0);
    let sample_uv=(vec2f(pix)+0.5)/vec2f(dims);
    let clip=vec4f(sample_uv*vec2f(2,-2)+vec2f(-1,1),sample_depth,1);
    let point=frame.inv_view_proj*clip;
    let normal=g1_normal_world(textureLoad(g_normal_rough,pix,0));
    // At a silhouette the chosen full-resolution surface may differ from
    // the legacy filtered receiver. Do not mix transport across that edge.
    let z=linear_depth(depth);
    if sample_depth<1.0 && abs(point.w)>1e-8 && dot(normal,n_world)>0.7
        && abs(linear_depth(sample_depth)-z)<max(0.05,0.03*z) {
        cube=ac_lookup(point.xyz/point.w,normal);
    }
    return cube;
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

    // Fuse estimates once per receiver in E/pi space. Never substitute probe
    // irradiance for incident radiance inside the per-ray screen tracer.
    var cube:AcLookup;
    let use_cubes=select(GI_WORLD_CASCADE,GE_HYBRID_AMBIENT,GE_HYBRID_RAY);
    if use_cubes && frame.ssrtgi_filter.w>=2.0 && (PT_AUDIT_PAGE==0u || PT_AUDIT_PAGE==9u || PT_AUDIT_PAGE==13u) {
        cube=ssrtgi_receiver_cube(in,depth,n_world);
        if PT_AUDIT_PAGE==9u {
            // receiver, first usable level (1..3), final cache weight, accepted donors
            return vec4f(1.0,f32(cube.level),cube.weight,f32(cube.donors));
        }
        cube.light=knee(cube.light);
        if cube.weight>=1.0 {
            if PT_AUDIT_PAGE==13u {
                return vec4f(0,0,0,select(1.,frame.ssrtgi_quality.x,frame.ssrtgi_filter.z>0.5));
            }
            return vec4f(cube.light,1);
        }
    }
    if PT_AUDIT_PAGE==9u {return vec4f(1,0,0,0);}
    let u = hemisphere_random(vec2u(in.pos.xy));
    let dir = hemisphere_direction(n_world, u);
    if mode == 13 { return vec4f(0.5 + 0.5 * dir, 0.0); }
    let quality = rgb_trace_quality();
    let ray = trace_gi_ray(p_view, n_world, dir, quality);
    let hit = ray.hit;
    // Diagnostics continue to represent ray zero, like the direction view.
    if PT_AUDIT_PAGE == 8u { return vec4f(audit_world_verify); }
    if PT_AUDIT_PAGE == 7u { return vec4f(audit_world_coverage); }
    if PT_AUDIT_PAGE == 6u { return vec4f(audit_world); }
    if PT_AUDIT_PAGE == 4u {
        // 0 is no receiver; 1=sky, 2=screen, 3=proxy. NEE counts only
        // actual bounded visibility queries, not rejected lights.
        return vec4f(f32(hit.source + 1u), f32(pt_audit_rays.z), vec2f(audit_screen_steps));
    }
    if PT_AUDIT_PAGE == 3u { return pack_gi_work(pt_audit_proxy.xy); }
    if PT_AUDIT_PAGE == 5u { return pack_gi_work(pt_audit_proxy.zw); }
    let raw_radiance = ray.radiance;

    // Расширенный дебаг: визуализация вместо радианса (w = 0 — в историю
    // не попадает; смена debug-вью в любом случае меняет ключ сброса).
    if (mode == 12) {
        return vec4f(hit_viz(hit, quality.screen_distance), 0.0);
    }
    if (mode == 14) {
        return vec4f(raw_radiance / (vec3f(1.0) + raw_radiance), 0.0); // Рейнхард-превью
    }

    // Ограждение от битых лучей (экранный марш за камерой даёт вырожденные
    // uv; случайные лучи в точной плоскости w=0 — NaN при проекции):
    // NaN/Inf в ¼-буфере протекает через gi_apply → туман → TAA (история
    // хранит их вечно), а блум раздувает пиксель в чёрный блок. w = 0
    // помечает кадр невалидным — накопление на следующем кадре сбрасывается.
    let first = knee(raw_radiance);
    let first_valid = hit.source != HIT_UNKNOWN && all(abs(first) < vec3f(1.0e30));
    let rays = select(1u, u32(frame.ssrtgi_quality.x), frame.ssrtgi_filter.z > 0.5);
    if rays == 1u {
        if !first_valid { return ssrtgi_sample_output(vec4f(0.0)); }
        if cube.weight>0.0 {return ssrtgi_sample_output(vec4f(mix(first,cube.light,cube.weight),1));}
        return ssrtgi_sample_output(vec4f(first, 1.0)); // RGB reprojection runs on the completed fresh lattice.
    }
    var sum = select(vec3f(0.0), first, first_valid);
    var count = select(0.0, 1.0, first_valid);
    for (var i = 1u; i < rays; i++) {
        // Distinct Cranley-Patterson offsets of the unchanged ray-zero STBN seed.
        let random = fract(u + f32(i) * vec2f(0.754877666, 0.569840296));
        let next_dir = hemisphere_direction(n_world, random);
        let next = trace_gi_ray(p_view, n_world, next_dir, quality);
        let sample = knee(next.radiance);
        if next.hit.source != HIT_UNKNOWN && all(abs(sample) < vec3f(1.0e30)) {
            sum += sample;
            count += 1.0;
        }
    }
    if count == 0.0 { return ssrtgi_sample_output(vec4f(0.0)); }
    let estimate=sum/count;
    if cube.weight>0.0 {return ssrtgi_sample_output(vec4f(mix(estimate,cube.light,cube.weight),1));}
    return ssrtgi_sample_output(vec4f(estimate, 1.0));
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
    let u = hemisphere_random(vec2u(in.pos.xy));
    let rays = u32(clamp(frame.normals.y, 1.0, 8.0));
    let quality = sh_trace_quality();
    var sum: ShL1Irradiance;
    var rgb_sum = vec3f(0.0);
    var count = 0.0;
    for (var ray = 0u; ray < rays; ray++) {
        // Cranley-Patterson offsets: ray zero preserves the old sample,
        // other rays cover distinct points of the same mixture PDF.
        let random = fract(u + f32(ray) * vec2f(0.754877666, 0.569840296));
        let sample = gi_sh_hemisphere(geometric, random.x, 6.2831853 * random.y);
        if !(sample.pdf > 0.0 && all(abs(sample.direction) <= vec3f(1.01))) { continue; }
        let traced = trace_gi_ray(p_view, geometric, sample.direction, quality);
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
