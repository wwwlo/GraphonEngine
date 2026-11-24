// Общий шейдинг поверхности (прямой свет: солнце + кластерные точечные +
// ambient APV/hemi) — единый источник правды для deferred-пасса
// (shaders/light.wgsl) и forward-прохода мешей (shaders/mesh_forward.wgsl).
// Декларации буферов/текстур живут тут: deferred биндит их в группе 1 рядом
// с gbuffer (b0-b4), forward — в группе 1 как slim-набор (b5-b12), номера
// binding'ов общие (прецедент — probes.wgsl g1b10/11). Точечные источники и
// кластеры — биндинги кадровой группы g0b1/g0b2 (bgl_frame их уже содержит;
// модули, не импортирующие shading.wgsl (mesh.wgsl gbuffer), их просто не
// объявляют). Функции чистые: gbuffer-декод/вью-матрицы — ответственность
// вызывающего entry-модуля.

#import "common.wgsl"
#import "probes.wgsl"

const CLUSTER_STRIDE: u32 = 17u; // 1 + CLUSTER_LIST_CAP (resources.rs)

// Просвечивание листвы/ткани (SG-T2): сила backlight-термина. Маска и цвет
// берутся из trans × albedo (маска = «Пропускание» × «Сила просвета»,
// свёрнута в params2.x на CPU — stage.rs; deferred читает её из gbuffer2.a,
// forward — из записи инстанса); SSS_GAIN — максимум при маске 1.
// Геометрия — классическая аппроксимация «свет сквозь тонкую пластину»:
// вклад растёт с (-n·l). Теневой фактор ЕСТЬ (решение 2026-10-24: в тени
// просвета нет) — солнце гасит марш к солнцу сквозь чужой окклюдер, точечные
// — отдельный запрос со смещением к свету. Собственная карточка себя не
// перекрывает: точка шейдинга лежит на плоскости её же глубины в атласе.
const SSS_GAIN: f32 = 6.0;

@group(0) @binding(1) var<uniform> point_lights: array<PointLight, 32>;
@group(0) @binding(2) var<storage, read> light_clusters: array<u32>;

@group(1) @binding(5) var linear_sampler: sampler;
@group(1) @binding(6) var shadow_vis: texture_2d<f32>; // накопленный теневой TAA
@group(1) @binding(7) var ssao_tex: texture_2d<f32>;
@group(1) @binding(8) var point_atlas: texture_depth_2d;   // 38d
@group(1) @binding(9) var point_cmp: sampler_comparison;   // 38d
@group(1) @binding(12) var sao_tex: texture_2d<f32>;       // второй AO (GShade SAO)
// Спекулярный IBL (Этап 1 плана отражений): префильтрованная кубмапа
// окружения (бейк — env_spec_bake.wgsl) + split-sum BRDF LUT. Биндятся
// в оба световых набора (bgl_light/bgl_forward_light); номера общие.
@group(1) @binding(13) var env_spec: texture_cube<f32>;
@group(1) @binding(14) var brdf_lut: texture_2d<f32>;
// Тени солнца в ЗЕРКАЛЬНОМ кадре (Э4 плана снятия ограничений): мини-атлас
// planar_shadow (2 каскада зеркальной камеры). Основной кадр экранный
// shadow_vis не маршит — биндится основной атлас, ветка не бежит
// (флаг frame.debug_extra.z = 0).
@group(1) @binding(15) var sun_shadow_atlas: texture_depth_2d;

// Тени — Tiny Glade (фаза 5b): марч и накопление живут в стадии shadow_taa
// (экранное разрешение); здесь одна билинейная выборка накопленного поля.
// Диагностические uv/каскад (deferred, misc.w) — отдельной функцией: указатели
// в сигнатурах ломают универсальный импортёр свободных графов (SG20a).
fn shadow_vis_factor(screen_uv: vec2f) -> f32 {
    return textureSampleLevel(shadow_vis, linear_sampler, screen_uv, 0.0).r;
}

// Атлас-марш теней солнца для зеркального кадра (Э4): экранный shadow_vis
// принадлежит главной камере, зеркалу чужой — честный марш по выделенному
// атласу зеркальной камеры. Каскад — общий cascade_index по view-дистанции
// (сплиты зеркального uniform'а), матрицы — frame.csm зеркала, тайлинг —
// общая конвенция cascade_tile + сторона тайла shadow_extra.w (зеркальный
// uniform пишет сторону МИНИ-атласа). Один point-тап с normal-offset'ом:
// полутень и PCF зеркалу не нужны (отражение долевое, искажённое волнами).
fn mirror_sun_shadow(n: vec3f, world: vec3f, view_dist: f32) -> f32 {
    let k = cascade_index(view_dist);
    let vp = frame.csm[k];
    let tile = frame.shadow_extra.w;
    let radius = frame.csm_radii[k];
    let texel_world = 2.0 * radius / tile;
    let sun_l = normalize(frame.sun_dir.xyz);
    // Normal-offset против acne (та же идея, что в shadow_march).
    let offset_n = select(sun_l, n, dot(n, sun_l) > 0.0);
    let shifted = world + offset_n * texel_world * frame.shadow_extra.x;
    let c = vp * vec4f(shifted, 1.0);
    let depth_rec = c.z / c.w;
    let uv_full = vec2f(c.x * 0.5 + 0.5, 0.5 - c.y * 0.5) * 0.5 + cascade_tile(k);
    let dims = vec2i(vec2f(tile * 2.0));
    let px = clamp(vec2i(uv_full * vec2f(tile * 2.0)), vec2i(0), dims - vec2i(1));
    let d = textureLoad(sun_shadow_atlas, px, 0);
    // Биас: slope-порог shadow_extra.y в теневых текселях + полтексела.
    let bias = texel_world * (frame.shadow_extra.y + 0.5);
    return select(0.0, 1.0, depth_rec - bias <= d);
}

// xy = uv внутри каскада (v = 0.5 − 0.5·ndc.y — конвенция атласа),
// z = pos.z, w = индекс каскада.
fn shadow_debug_pos(world: vec3f, view_dist: f32) -> vec4f {
    let idx = cascade_index(view_dist);
    let pos = frame.csm[idx] * vec4f(world, 1.0);
    return vec4f(pos.x * 0.5 + 0.5, 0.5 - pos.y * 0.5, pos.z, f32(idx));
}

// GGX: D — Trowbridge-Reitz, V — Smith separable, F — Schlick.
fn g1_smith(n_dot_x: f32, a2: f32) -> f32 {
    return 2.0 * n_dot_x / (n_dot_x + sqrt(a2 + (1.0 - a2) * n_dot_x * n_dot_x));
}

fn shade(n: vec3f, l: vec3f, v: vec3f, f0: vec3f, rough: f32, albedo: vec3f, metal: f32) -> vec3f {
    let h = normalize(l + v);
    let n_dot_l = max(dot(n, l), 0.0);
    if (n_dot_l <= 0.0) { return vec3f(0.0); }
    let n_dot_v = max(dot(n, v), 1e-4);
    let n_dot_h = max(dot(n, h), 0.0);
    let v_dot_h = max(dot(v, h), 0.0);

    let a = rough * rough;
    let a2 = a * a;
    let d = a2 / (3.14159265 * pow(n_dot_h * n_dot_h * (a2 - 1.0) + 1.0, 2.0));
    let vis = (g1_smith(n_dot_l, a2) * g1_smith(n_dot_v, a2)) / (4.0 * n_dot_l * n_dot_v);
    let f = fresnel_schlick(v_dot_h, f0);

    let specular = d * vis * f;
    let kd = (vec3f(1.0) - f) * (1.0 - metal);
    let diffuse = kd * albedo / 3.14159265;
    // Sheen (ткань): распределение Charlie + велвет-видимость вместо Smith —
    // энергия на скользящих углах, где GGX почти пуст (SPI SIGGRAPH 2017,
    // игровой разбор Narkowicz «Cloth Shading»). Smith пропущен целиком;
    // знаменатель V > 0 всегда (n_dot_l > 0, n_dot_v ≥ 1e-4), sin_th ∈ [0,1]
    // при rough ≥ 0.045 — NaN нет.
    // shortcut: sheen без ручек (цвет = albedo, сила фиксирована) — свободных
    // слотов в записи инстанса нет; развести при её расширении
    let sin_th = sqrt(max(0.0, 1.0 - n_dot_h * n_dot_h));
    let d_charlie = (2.0 + 1.0 / rough) * pow(sin_th, 0.5 / rough) / 6.2831853;
    let v_charlie = 1.0 / (4.0 * max(n_dot_l + n_dot_v - n_dot_l * n_dot_v, 1e-4));
    let sheen = albedo * d_charlie * v_charlie;
    return (diffuse + specular + sheen) * n_dot_l;
}

// Комбинация SSAO (GTAO) со вторым AO (GShade AO_SAO): min вместо умножения —
// объединение окклюзии без двойного затемнения щелей; выключенный (стейдж
// скипает пассы, sao_tex не пишется) не трогает AO.
fn combine_ao(ssao_r: f32, uv: vec2f) -> f32 {
    var ao = ssao_r;
    if (frame.sao.x > 0.5) {
        ao = min(ao, textureSampleLevel(sao_tex, linear_sampler, uv, 0.0).r);
    }
    return ao;
}

// Солнце + CSM-тени + просвет (backlight, SG-T2). Вызывающий гейтит по
// frame.sun_dir.w > 0. Теневая сила — frame.shadows.x: 0 = теней нет, но
// солнце горит (shadow = 1 повсюду; фототест A/B). Дебаг-выходы deferred
// (misc.w) делаются вызывающим через sample_shadow напрямую — здесь без них.
fn sun_lighting(
    n: vec3f, l: vec3f, v: vec3f,
    f0: vec3f, rough: f32, albedo: vec3f, metal: f32, trans: f32,
    world: vec3f, view_dist: f32, screen_uv: vec2f,
) -> vec3f {
    // Теневой фактор: основной кадр — экранный shadow_vis (накопитель
    // shadow_taa); зеркальный кадр с planar.shadows (Э4) — атлас-марш
    // своего мини-CSM (debug_extra.z, prepare зеркального uniform'а).
    // Ветка uniform по кадру — тяжёлый марш не гоняется на основном
    // кадре (select вычислил бы оба пути).
    var shadow: f32;
    if (frame.debug_extra.z > 0.5) {
        shadow = mirror_sun_shadow(n, world, view_dist);
    } else {
        shadow = shadow_vis_factor(screen_uv);
    }
    let radiance = frame.sun_color.rgb * frame.sun_dir.w;
    let sun_shadow = mix(1.0, shadow, frame.shadows.x);
    var result = shade(n, l, v, f0, rough, albedo, metal) * radiance * sun_shadow;
    // Backlight (SG-T2): view-аппроксимация «тонкой пластины»
    // (GDC 2010, Approximating Translucency) — свет за точкой
    // относительно зрителя, БЕЗ нормали: карточки листвы экспортёров
    // сплошь с «нормалью вверх» (под ветер), -dot(n,l) на них ноль.
    // Гаснет в тени (марш к солнцу упирается в чужой окклюдер);
    // собственная карточка себя не перекрывает — точка на той же
    // плоскости, что её глубина в атласе. Тени выключены (или сила 0)
    // → sun_shadow = 1, просвет везде. trans==0 гасит термин сам.
    let back = pow(saturate(dot(v, -l)), 2.0);
    // Защита от двойного счёта: грань, уже ловящая прямой солнечный
    // свет (кромки/завороты ткани), не получает ещё и просвет —
    // иначе прямой+backlight стекаются (маска × GAIN 6) и блюм
    // разносит пиксель. Нормали листвы «вверх» дают dot≈0 — ворот
    // их не трогает.
    let back_gate = 1.0 - saturate(dot(n, l));
    result += albedo * trans * back * back_gate * radiance * sun_shadow * SSS_GAIN;
    return result;
}

// Точечные света через кластеры (фаза 3, приём Bevy): поверхность шейдит
// только огни своего кластера 16×16×16 (с 38b — индексированные
// списки: счётчик + индексы, без перебора 32 бит). Включает тени точечных
// (атлас граней, линейная глубина) и просвет тем же накоплением.
fn clustered_points(
    screen_uv: vec2f, dist_frag: f32,
    world: vec3f, n: vec3f, v: vec3f,
    f0: vec3f, rough: f32, albedo: vec3f, metal: f32, trans: f32,
) -> vec3f {
    let nd = clamp((dist_frag - frame.misc.x) / (frame.misc.y - frame.misc.x), 0.0, 0.9999);
    let slice = i32(nd * 16.0);
    let cx = min(i32(screen_uv.x * 16.0), 15);
    let cy = min(i32(screen_uv.y * 16.0), 15);
    let cluster = u32((slice * 16 + cy) * 16 + cx) * CLUSTER_STRIDE;
    let n_lights = light_clusters[cluster];

    var result = vec3f(0.0);
    for (var j = 0u; j < n_lights; j++) {
        let pl = point_lights[light_clusters[cluster + 1u + j]];
        let to_light = pl.pos_radius.xyz - world;
        let dist = length(to_light);
        let r = pl.pos_radius.w;
        if (dist < r) {
            let l = to_light / dist;
            // Тени точечных (38d): атлас граней, линейная глубина.
            let shadow = point_shadow_factor(world, n, pl, point_atlas, point_cmp);
            // Backlight точечных (SG-T2) слагаемым того же накопления —
            // импортер свободных графов держит одно += на if; view-формула
            // та же, что у солнца (нормали листвы «вверх»). Теневой запрос
            // БЕЗ смещения (нулевой нормаль): бэкфейсу acne не страшен —
            // его собственная глубина равна пробе (bias 0.004 в z_ref
            // уже проходит), а смещение у разрывов глубины (край проёма)
            // читает соседние тексели и даёт полосатый вердикт. Чужой
            // окклюдер между огнём и поверхностью гасит термин.
            let back = pow(saturate(dot(v, -l)), 2.0);
            let back_shadow = point_shadow_factor(world, vec3f(0.0), pl, point_atlas, point_cmp);
            // Тот же ворот от двойного счёта, что у солнца выше.
            let back_gate = 1.0 - saturate(dot(n, l));
            result += shade(n, l, v, f0, rough, albedo, metal) * pl.color.rgb
                * point_light_falloff(dist, r) * spot_factor(pl, l) * shadow
                + albedo * trans * back * back_gate * pl.color.rgb
                    * point_light_falloff(dist, r) * spot_factor(pl, l)
                    * back_shadow * SSS_GAIN;
        }
    }
    return result;
}

// Ambient: запечённый объём проб (APV) вместо hemi, когда объём
// покрывает точку; в режиме ProbeVolume диффузный ambient гасим полностью —
// индирект приходит через gi_apply (иначе двойной счёт). Спекулярный IBL
// от окружения в ProbeVolume остаётся: проб-вольюмы хранят только диффузный
// SH, двойного счёта для глянца нет.
fn ambient_lighting(
    world: vec3f, n: vec3f, v: vec3f,
    albedo: vec3f, rough: f32, f0: vec3f, ao: f32,
) -> vec3f {
    var diffuse = vec3f(0.0);
    if (frame.gi_accum.z < 0.5) {
        if (probe_has_volume() && probe_contains(world)) {
            diffuse = probe_irradiance(world, n) * albedo * ao;
        } else {
            let hemi = mix(frame.ambient_ground.rgb, frame.ambient_sky.rgb, n.y * 0.5 + 0.5);
            diffuse = hemi * albedo * ao;
        }
    }
    return diffuse + env_specular(n, v, rough, f0, ao);
}

// Спекулярный IBL (split-sum): префильтр окружения по отражённому лучу ×
// масштаб Френеля из BRDF LUT (f0 применяется здесь, кубмапа запекается
// при f0=1). Взаимодействие с SSR (Этап 2 плана отражений): стохастический
// SSR + BVH-фолбэк оценивают тот же GGX-интеграл, что и этот префильтр,
// поэтому при включённом SSR (frame.post.y) IBL гасится целиком — сумма
// дала бы двойной счёт. IBL остаётся путём «SSR выключен» и эталоном
// для A/B-смоков. Если фолбэк на грубом окажется бедным (небо/прокси
// без размытия) — вернуть roughness-blend по данным здесь.
const ENV_SPEC_MIPS: f32 = 8.0; // зеркало ENV_SPEC_MIPS в env_spec_bake.wgsl

fn env_specular(n: vec3f, v: vec3f, rough: f32, f0: vec3f, ao: f32) -> vec3f {
    if (frame.sky.w < 0.5) {
        return vec3f(0.0);
    }
    let r = reflect(-v, n);
    let prefiltered = textureSampleLevel(env_spec, linear_sampler, r, rough * (ENV_SPEC_MIPS - 1.0)).rgb;
    let n_dot_v = clamp(dot(n, v), 0.0, 1.0);
    let dims = textureDimensions(brdf_lut);
    let brdf = textureLoad(
        brdf_lut,
        vec2i(vec2f(n_dot_v, rough) * vec2f(dims - vec2u(1u)) + vec2f(0.5)),
        0,
    ).rg;
    let ssr_off = 1.0 - frame.post.y;
    return prefiltered * (f0 * brdf.x + brdf.y) * ao * ssr_off;
}
