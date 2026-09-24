// SSRTGI «полный картофель» (Tiny Glade; рефакторинг 2026-09). 1 косинус-луч
// на тексель ¼-разрешения, мапч по глубине с бисекцией и честной толщиной
// (band ≥ шаг марша — стены между сэмплами не проскакивают); лестницы
// depth-квантования отсеиваются парой point+bilinear (приём из гиста автора
// Tiny Glade, raymarch.hlsl). Попадание — радианс LightBuffer (прямой свет
// + emissive) через мягкое колено: жёсткий кламп 1.5 пробивался солнцем
// почти везде, и GI вырождался в равномерную тёплую заливку без контраста.
// Промах экрана — BVH-прокси сцены, затем процедурное небо.
// Зерно шума привязано к МИРУ (экранный pix заставлял шум ползти по
// поверхности при движении камеры), фаза вращается золотым углом — дожимает TAA.
//
// Расширенный дебаг (15–17 пишут визуализацию прямо в ¼-таргет, composite
// показывает как есть; 18/19 пишет gi_apply на полном кадре):
//   15 gi_hits     — класс попадания (зелёный = экран, синий = прокси,
//                    красный = небо) и дистанция до него;
//   16 gi_rays     — направления косинус-лучей как нормали (базис/шум);
//   17 gi_scene    — сырой радианс попадания (Рейнхард) — светлячки и экранность;
//   18 gi_indirect — вклад GI изолированно (полное разрешение, ×2);
//   19 gi_raw      — то же без 3×3-фильтра апсемпла (что даёт фильтр).

#import "common.wgsl"
#import "proxies.wgsl"

@group(1) @binding(0) var scene: texture_2d<f32>;      // reflect (сцена + SSR)
@group(1) @binding(1) var g_depth: texture_depth_2d;
@group(1) @binding(2) var g_normal_rough: texture_2d<f32>;
@group(1) @binding(3) var linear_sampler: sampler;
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
const KNEE_START = 1.5;
const KNEE_CEILING = 4.0;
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

// Обёртка BVH-трейса: принимает view-луч, возвращает xyz точки попадания
// (view) и w = t (>0 — есть попадание).
fn trace_proxies(ro_v: vec3f, rd_v: vec3f) -> vec4f {
    let ro = (frame.inv_view * vec4f(ro_v, 1.0)).xyz;
    let rd = normalize((frame.inv_view * vec4f(rd_v, 0.0)).xyz);
    let t = proxy_trace(ro, rd);
    if (t < 0.0) {
        return vec4f(0.0);
    }
    return vec4f(ro_v + rd_v * t, t);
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
    let depth = surface_depth(full_uv);
    if (depth >= 1.0) {
        return vec4f(0.0); // небо GI не получает
    }
    let mode = i32(frame.params.y + 0.5);

    let n_world = oct_normal_world(textureSampleLevel(g_normal_rough, linear_sampler, full_uv, 0).xy);
    let p_view = view_pos(full_uv, depth);
    let dir = hemisphere_direction(n_world, p_view);
    let dir_view = normalize((frame.view * vec4f(dir, 0.0)).xyz);

    // Экранный марш; промах — аналитические прокси сцены, если и те мимо
    // (или хит за экраном) — процедурное небо.
    var hit = march_screen(p_view, dir_view);
    if (hit.uv.x >= 0.0) {
        hit.source = HIT_SCREEN;
    } else {
        let proxy = trace_proxies(p_view, dir_view);
        if (proxy.w > 0.0) {
            let uv = project_to_uv(proxy.xyz);
            if (uv.x >= 0.0 && uv.x <= 1.0 && uv.y >= 0.0 && uv.y <= 1.0) {
                hit = TraceHit(uv, proxy.w, HIT_PROXY);
            }
        }
    }

    // Радианс: экран/прокси — HDR LightBuffer у попадания, промах — небо.
    // Диск солнца в GI не нужен (прямое солнце уже в LightBuffer): 24×-диск
    // из sky_radiance при sun=8 даёт ~38 и превращает редкие небесные промахи
    // в белые светлячки-точки на полу.
    var raw_radiance = sky_radiance(dir, 0.0) * 0.6;
    if (hit.source != HIT_SKY) {
        raw_radiance = textureSampleLevel(scene, linear_sampler, hit.uv, 0).rgb
            * edge_fade(hit.uv, EDGE_FADE);
    }

    // Расширенный дебаг: визуализация вместо радианса.
    if (mode == 15) {
        return vec4f(hit_viz(hit), 1.0);
    }
    if (mode == 16) {
        return vec4f(0.5 + 0.5 * dir, 1.0);
    }
    if (mode == 17) {
        return vec4f(raw_radiance / (vec3f(1.0) + raw_radiance), 1.0); // Рейнхард-превью
    }

    return vec4f(knee(raw_radiance), 1.0);
}
