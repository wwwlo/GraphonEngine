// SSR (фаза 3): screen-space отражения. Мапч отражённого луча по глубине
// + бинарный рефайн; цвет — из LightBuffer (сцена до тумана). Выход:
// reflect = scene + отражение (френель по f0 = mix(0.04, albedo, metal)).
// Этап 2 плана отражений (2026-11-22): жёсткий гейт rough ≤ 0.35 снят —
// направление луча джиттерится внутри GGX-лобы ∝ roughness (blue-noise
// tap + сдвиг по номеру кадра, усреднение даёт итоговый TAA: пасс до
// TAA, отдельное накопление не нужно). Грубые поверхности отражают наравне
// с гладкими; толщина полосы попадания растёт с rough (след конуса).
// Фаза 5c (Tiny Glade §9): вторым таргетом пишется маска промахов —
// compute-компакция собирает их в список, и BVH-фолбэк трассирует только
// промахи (см. ssr_fallback.wgsl).
// Этап 1 плана «аналог HDRP» (2026-11-24): мapч по max-пирамиде глубины
// (b7) вместо квадратичного перебора — ячейка хранит максимум глубины
// («пол»): луч, выходящий из ячейки раньше пола, перепрыгивает её целиком;
// касание пола — спуск на мип точнее; точный тест со слэбом толщины —
// на mip 0. A/B: GRAPHON_SSR_HIZ=0 — прежний квадратичный мapч.
// Этап 2 плана «аналог HDRP» (2026-11-24): джиттер луча — VNDF-сэмпл
// полу-вектора GGX (Heitz 2018, форма SampleGGX_VNDF из HDRP) вместо
// cone_jitter: плотность ∝ D(h)·(v·h), усреднение TAA чище стыкуется
// с префильтрованным IBL (α = rough² — конвенция importance_ggx). Отсев
// NdotL ≤ 0 — промах в BVH-фолбэк (паритет HDRP). A/B: GRAPHON_SSR_VNDF=0
// — прежний cone_jitter.

#import "common.wgsl"

// Hi-Z обход (пирамида b7) vs прежний квадратичный мapч. Замена константы
// на false — на уровне пайплайна (frame_init, GRAPHON_SSR_HIZ=0).
const SSR_HIZ: bool = true;
// VNDF-джиттер (полу-вектор из видимых нормалей GGX) vs прежний
// cone_jitter (NDF-конус вокруг идеального отражения). Замена на false —
// на уровне пайплайна (frame_init, GRAPHON_SSR_VNDF=0).
const SSR_VNDF: bool = true;

@group(1) @binding(0) var scene: texture_2d<f32>;
@group(1) @binding(1) var g_depth: texture_depth_2d;
@group(1) @binding(2) var g_normal_rough: texture_2d<f32>;
@group(1) @binding(3) var g_metal: texture_2d<f32>;
@group(1) @binding(4) var linear_sampler: sampler;
// g0 нужен для шероховатости в режимах RG16/RGB10A2 (там она в g0.a —
// общий декод g1_rough; в режиме 0 читается g1.b) и для альбедо металлов
// (окраска F0 отражения, паритет с shading.wgsl).
@group(1) @binding(5) var g_albedo_ao: texture_2d<f32>;
// Blue-noise тайл 64² (R8, Repeat) — джиттер луча. Спатиотемпоральная
// пара (u,v) — два тапа (второй — пол-плитки в сторону) + золотая фаза
// по кадру из frame.shadows.y (идиома shadow.wgsl, Wolfe 2021): паттерн
// эволюционирует на месте, а не скользит по экрану — целочисленный сдвиг
// тайла давал когерентный дрейф шума в верхний левый угол.
@group(1) @binding(6) var blue_noise: texture_2d<f32>;
// Max-пирамида глубины (R32Float, сид — depth_merged): Hi-Z мapч. Читается
// textureLoad'ом по мипам — базовое вью несёт всю цепочку.
@group(1) @binding(7) var depth_pyramid: texture_2d<f32>;

struct SsOut {
    @location(0) color: vec4f,   // reflect = scene + отражение
    @location(1) miss: f32,      // маска промахов для BVH-фолбэка
};

// Джиттер отражённого направления внутри GGX-лобы ∝ a2 (rough⁴) — тот же
// estimator, что и префильтр IBL (env_spec_bake.importance_ggx, зеркало):
// MC-оценка конусного интеграла, усредняемая TAA по кадрам. Путь
// GRAPHON_SSR_VNDF=0 (Этап 2 плана «аналог HDRP» идёт через
// sample_ggx_vndf ниже).
fn cone_jitter(d: vec3f, xi: vec2f, a2: f32) -> vec3f {
    let phi = 6.28318530718 * xi.x;
    let cos_th = sqrt((1.0 - xi.y) / (1.0 + (a2 - 1.0) * xi.y));
    let sin_th = sqrt(max(0.0, 1.0 - cos_th * cos_th));
    let t = normalize(cross(
        select(vec3f(0.0, 1.0, 0.0), vec3f(1.0, 0.0, 0.0), abs(d.y) > 0.999),
        d,
    ));
    let b = cross(d, t);
    let h = t * (sin_th * cos(phi)) + b * (sin_th * sin(phi)) + d * cos_th;
    return normalize(2.0 * dot(d, h) * h - d);
}

// VNDF-сэмпл полу-вектора GGX (Heitz 2018, «Sampling the GGX Distribution
// of Visible Normals», изотропный случай) — та же форма, что SampleGGX_VNDF
// в HDRP (ScreenSpaceReflections.compute). Плотность ∝ D(h)·(v·h): лучи
// не размазываются мимо лобы на скользящих углах, усреднённое по TAA
// отражение чище стыкуется с префильтрованным IBL. Конвенция α = rough² —
// как у importance_ggx/env_spec_bake (паритет estimator'а). v — к камере,
// n — нормаль поверхности (view-пространство). Возвращает полу-вектор h.
fn sample_ggx_vndf(n: vec3f, v: vec3f, alpha: f32, xi: vec2f) -> vec3f {
    // Тангенциальный базис вокруг n (паритет importance_ggx).
    let t = normalize(cross(
        select(vec3f(0.0, 1.0, 0.0), vec3f(1.0, 0.0, 0.0), abs(n.y) > 0.999),
        n,
    ));
    let b = cross(n, t);
    // v в локальном кадре (z вдоль n).
    let vl = vec3f(dot(v, t), dot(v, b), dot(v, n));
    // 3.2: полусферическая конфигурация (масштаб α).
    let vh = normalize(vec3f(alpha * vl.x, alpha * vl.y, vl.z));
    // 4.1: ортонормированный базис плоскости проекции (вырождение
    // lensq = 0 — vh в полюсе, любой азимут подходит).
    let lensq = vh.x * vh.x + vh.y * vh.y;
    let tt = select(
        vec3f(1.0, 0.0, 0.0),
        vec3f(-vh.y, vh.x, 0.0) * inverseSqrt(lensq),
        lensq > 0.0,
    );
    let bb = cross(vh, tt);
    // 4.2: параметризация спроецированной области (квадратный диск).
    let r = sqrt(xi.x);
    let phi = 6.28318530718 * xi.y;
    let t1 = r * cos(phi);
    let t2 = r * sin(phi);
    let s = 0.5 * (1.0 + vh.z);
    let t2b = (1.0 - s) * sqrt(max(0.0, 1.0 - t1 * t1)) + s * t2;
    // 4.3: репроекция на полусферу.
    let nh = t1 * tt + t2b * bb + sqrt(max(0.0, 1.0 - t1 * t1 - t2b * t2b)) * vh;
    // 3.4: обратный масштаб в эллипсоид; z ≥ 0 — нормаль всегда вверх.
    let hl = normalize(vec3f(alpha * nh.x, alpha * nh.y, max(0.0, nh.z)));
    return normalize(t * hl.x + b * hl.y + n * hl.z);
}

@fragment
fn fs_ssr(in: VsOut) -> SsOut {
    var out: SsOut;
    out.color = vec4f(0.0);
    out.miss = 0.0;

    let color = textureSampleLevel(scene, linear_sampler, in.uv, 0).rgb;
    let dims = textureDimensions(g_depth);
    let pix = vec2i(in.uv * vec2f(dims));
    let depth = textureLoad(g_depth, pix, 0);
    if (depth >= 1.0 || frame.post.y < 0.5) {
        out.color = vec4f(color, 1.0);
        return out; // небо/выключен: passthrough
    }

    let g0 = textureSampleLevel(g_albedo_ao, linear_sampler, in.uv, 0);
    let g1 = textureSampleLevel(g_normal_rough, linear_sampler, in.uv, 0);
    let rough = g1_rough(g0, g1);
    if (rough > frame.output.z) {
        // Выше пользовательского порога трассировка полностью выключена.
        // miss=1 отправляет пиксель в fallback, который оставит только
        // префильтрованное окружение / reflection-пробы без BVH-лучей.
        out.color = vec4f(color, 1.0);
        out.miss = 1.0;
        return out;
    }

    let p_view = view_pos(in.uv, depth);
    let n_view = g1_normal(g1);
    let v_dir = normalize(-p_view);
    // Микрофасетное отражение вокруг идеального: джиттер ∝ roughness.
    // a2 = rough⁴ — та же кривая, что у IBL-префильтра (lod=rough*7).
    let a2 = pow(max(rough, 0.045), 4.0);
    // Спатиотемпоральный джиттер: blue-noise по пространству + золотая
    // фаза по кадрам. Фазы ξx/ξy — разные иррациональные шаги, пара
    // декоррелирована и в пространстве (пол-плитки), и во времени.
    let bn_uv = in.pos.xy / 64.0;
    let bn = vec2f(
        textureSampleLevel(blue_noise, linear_sampler, bn_uv, 0.0).r,
        textureSampleLevel(blue_noise, linear_sampler, bn_uv + vec2f(0.5, 0.31), 0.0).r,
    );
    let xi = vec2f(
        fract(bn.x + frame.shadows.y * 0.61803398875),
        fract(bn.y + frame.shadows.y * 0.38196601125),
    );
    var r_dir: vec3f;
    if (SSR_VNDF) {
        // Этап 2 плана «аналог HDRP»: полу-вектор из VNDF GGX, отражение
        // точное. α = rough² — конвенция importance_ggx/env_spec_bake
        // (паритет estimator'а с префильтрованным IBL). Промах сэмпла
        // под поверхность — отсев NdotL (паритет HDRP), уходит в фолбэк.
        let alpha = pow(max(rough, 0.045), 2.0);
        let h = sample_ggx_vndf(n_view, v_dir, alpha, xi);
        let l_dir = normalize(reflect(-v_dir, h));
        if (dot(n_view, l_dir) <= 0.0) {
            out.color = vec4f(color, 1.0);
            out.miss = 1.0;
            return out;
        }
        r_dir = l_dir;
    } else {
        r_dir = cone_jitter(normalize(reflect(-v_dir, n_view)), xi, a2);
    }
    if (r_dir.z > -0.05) {
        // Отражённый луч уходит за верхнюю кромку экрана — попадание
        // невозможно; цвет сцены passthrough, промах — на BVH-фолбэк
        // (env-куб / прокси, см. ssr_fallback.wgsl).
        out.color = vec4f(color, 1.0);
        out.miss = 1.0;
        return out;
    }

    // === Мапч ===
    // Толщина полосы попадания растёт с дистанцией и с rough (след конуса:
    // грубый луч «промахивается» мимо тонких граней, полоса покрывает).
    let band_gain = 1.0 + rough * 2.0;
    var hit_uv = vec2f(-1.0);
    var march = p_view;
    // Границы бинарного рефайна (view-пространство): lo — над поверхностью,
    // hi — под ней; каждый мapч их выставляет.
    var lo = p_view;
    var hi = p_view;
    // Hi-Z только для перспективы: обход параметризован дистанцией L(t)
    // вдоль луча (деление на s = −r_dir.z); орто-лучам s не гарантирован
    // (r_dir.z ≥ 0 возможен) — там прежний квадратичный мapч.
    let use_hiz = SSR_HIZ && frame.gi_accum.w < 0.5;

    if (use_hiz) {
        // L = −view_z — линейная дистанция вдоль луча: L(t) = L0 + s·t.
        let L0 = -p_view.z;
        let s = -r_dir.z; // > 0.05 — гейт направления выше
        let max_mip = textureNumLevels(depth_pyramid) - 1u;
        // Старт — грубый, но не крошечный мип (HDRP стартует с mip 3–4):
        // с самого грубого луч рядом с геометрией сразу уходит в цепь
        // спусков и не прыгает.
        var mip = min(max_mip, 4u);
        // Последняя «чистая» дистанция (луч вышел из ячеек над полами) —
        // нижняя граница рефайна.
        var t_clear = 0.0;
        var t = 0.04; // старт = прежний первый шаг (i=1)
        for (var iter = 0; iter < 64; iter++) {
            let pos = p_view + r_dir * t;
            let uv = project_to_uv(pos);
            if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0 || t > 64.0) {
                break; // за кромкой экрана / исчерпан бюджет дистанции
            }
            let mw = max(dims.x >> mip, 1u);
            let mh = max(dims.y >> mip, 1u);
            let cf = uv * vec2f(f32(mw), f32(mh));
            let cl = min(vec2i(cf), vec2i(i32(mw) - 1, i32(mh) - 1));
            let d_floor = textureLoad(depth_pyramid, cl, i32(mip)).r;
            // t касания пола ячейки: L(t_floor) = linear_depth(d_floor).
            let L_floor = linear_depth(d_floor);
            let t_floor = (L_floor - L0) / s;
            // Выход из ячейки: ближайшая граница по x/y в направлении
            // движения. ndc = pos.xy / L; d(uv)/dt ∝ r.xy·L − pos.xy·s.
            let L = L0 + s * t;
            let gs = r_dir.xy * L - pos.xy * s;
            let ndc_bx = (select(f32(cl.x) / f32(mw), f32(cl.x + 1) / f32(mw), gs.x > 0.0)
                * 2.0 - 1.0) * frame.fog.z * frame.misc.z;
            let ndc_by = (1.0
                - select(f32(cl.y) / f32(mh), f32(cl.y + 1) / f32(mh), gs.y > 0.0) * 2.0)
                * frame.fog.z;
            var t_exit = t + max(t * 1e-3, 1e-4); // луч ‖ границе
            let dnx = r_dir.x - ndc_bx * s;
            if (abs(dnx) > 1e-6) {
                let tx = (ndc_bx * L0 - p_view.x) / dnx;
                if (tx > t) {
                    t_exit = min(t_exit, tx);
                }
            }
            let dny = r_dir.y - ndc_by * s;
            if (abs(dny) > 1e-6) {
                let ty = (ndc_by * L0 - p_view.y) / dny;
                if (ty > t) {
                    t_exit = min(t_exit, ty);
                }
            }
            if (t_floor <= t_exit) {
                // Касание пола внутри ячейки (включая «вошли уже под пол»).
                if (mip == 0u) {
                    // mip 0: пол = поверхность (сид пирамиды — depth_merged,
                    // паритет g_depth). Слэб толщины в единицах L; перебор —
                    // промах (тонкая стена пробита насквозь), паритет
                    // прежнего band-теста.
                    let band = (0.5 + 0.05 * t) * band_gain;
                    if (max(L - L_floor, 0.0) < band) {
                        hit_uv = uv; // уточнится общим рефайном ниже
                        lo = p_view + r_dir * t_clear;
                        // hi: точка касания пола; если вошли в ячейку уже
                        // под полом (t_floor < t_clear) — текущая точка.
                        let hi_t = max(clamp(t_floor, t_clear, t_exit), min(t, t_exit));
                        hi = p_view + r_dir * hi_t;
                        march = hi;
                    }
                    break; // поверхность этой ячейки проверена
                }
                mip -= 1u;
                continue; // тот же t — перепроверка на мипе точнее
            }
            t_clear = t_exit;
            t = t_exit + max(t_exit * 1e-4, 1e-5);
            mip = min(mip + 1u, max_mip);
        }
    } else {
        // Прежний мapч: квадратичный шаг (GRAPHON_SSR_HIZ=0 / ортокамера).
        for (var i = 1; i <= 32; i++) {
            let t = 0.04 * f32(i * i);
            let prev = march;
            march = p_view + r_dir * t;
            let uv = project_to_uv(march);
            if (uv.x < 0.0 || uv.x > 1.0 || uv.y < 0.0 || uv.y > 1.0) {
                break;
            }
            let sp = vec2i(uv * vec2f(dims));
            let sd = textureLoad(g_depth, sp, 0);
            if (sd >= 1.0) {
                continue;
            }
            let sz = view_pos(uv, sd).z;
            // Пересечение: луч перешёл через поверхность (знак разности
            // сменился), не улетев дальше полосы толщины.
            let band = (0.5 + 0.05 * t) * band_gain;
            if ((prev.z - sz) * (march.z - sz) < 0.0 && abs(march.z - sz) < band) {
                hit_uv = uv;
                hi = march;
                break;
            }
        }
        lo = p_view;
    }

    // Бинарный рефайн: 5 итераций между последней «чистой» точкой и
    // касанием поверхности.
    if (hit_uv.x >= 0.0) {
        for (var i = 0; i < 5; i++) {
            let mid = (lo + hi) * 0.5;
            let uv = project_to_uv(mid);
            let sp = vec2i(uv * vec2f(dims));
            let sd = textureLoad(g_depth, sp, 0);
            var sz = -1e5;
            if (sd < 1.0) {
                sz = view_pos(uv, sd).z;
            }
            if (mid.z > sz) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        hit_uv = project_to_uv((lo + hi) * 0.5);
    }

    var reflection = vec3f(0.0);
    out.miss = 1.0; // марч не нашёл попадание — фолбэк разберётся
    if (hit_uv.x >= 0.0) {
        out.miss = 0.0;
        let g2 = textureSampleLevel(g_metal, linear_sampler, in.uv, 0);
        let metal = g2.r;
        // F0 металла окрашивается альбедо — паритет с shading.wgsl.
        let f0 = mix(vec3f(0.04), g0.rgb, metal);
        // Френель Шлика по углу взгляда.
        let cos_theta = clamp(dot(n_view, v_dir), 0.0, 1.0);
        let fresnel = fresnel_schlick(cos_theta, f0);

        let reflected = textureSampleLevel(scene, linear_sampler, hit_uv, 0).rgb;
        reflection = reflected * fresnel * edge_fade(hit_uv, 6.0);
    }

    out.color = vec4f(color + reflection, 1.0);
    return out;
}
