#import "sky_selected.wgsl"
// Path-трассировщик в стиле webray (github.com/BLaZeKiLL/webray, MIT).
//
// ДВА кернела — структура Unigine «эффект → собственный temporal-фильтр»:
//   cs_trace   — 1 сэмпл на пиксель за кадр в pt_raw (чистый генератор);
//   cs_resolve — временной накопитель: репроекция истории по velocity
//                (небо/без velocity — по prev_view_proj), ЧТЕНИЕ истории по
//                репроецированному пикселю, валидация по глубине ПРОШЛОГО
//                кадра (information lost → сброс ПИКСЕЛЯ, не кадра),
//                укорачивание истории для быстрых пикселей, детектор смены
//                распределения по накопленному E[X²] (SVGF-style, k = 0 —
//                выкл: измерение показало, что без денойза он ловит либо
//                файлфлаи, либо ничего — см. docs) и EMA с капом
//                frame.pt_temporal.x кадров.
// Параметры (frame.pt_temporal): max_frames, depth_threshold, velocity_px,
// clamp_margin — числа Unigine 2.22 (см. stage.rs). x <= 0 → temporal
// выключен: старое поведение (накопление на месте + сброс по pt_scene_key,
// который в этом режиме снова учитывает движение камеры).
// RNG — PCG32 из webray.
//
// Светопередача — точное зеркало CPU-эталона crates/graphon_app/src/bin/
// pathtrace.rs (фаза 4): NEE-теневые лучи к солнцу и точечным огням,
// emissive, металл-зеркало, косинус-бонсы, полусферный ambient, шахматный
// пол, небо common.wgsl. Диэлектрик/преломления webray не переносились —
// в движке нет прозрачной геометрии. Анимированные объекты (прыгающий
// куб, пульс огней) не сбрасывают накопление ЦЕЛИКОМ: за движущимся
// объектом дисокклюзия ловится валидацией по глубине прошлого кадра
// (свежий шум вместо шлейфа), а освещение его поверхности сглаживается
// по velocity-репроекции.
//
// Режим DebugView::PathTrace: результат копозита — sum/count в pt_display
// (HDR), тонмаппинг делает composite.wgsl (mode 18) — тем же ACES, что и
// финал, для прямого сравнения с финальным кадром и reference.png.

#import "common.wgsl"
#import "triangle_query.wgsl"

// Startup specialization; the exact default compiles out every link access.
const PT_TRANSPORT_LINKS: bool = false;
#import "transport_links.wgsl"
const PT_ADAPTIVE_GI: bool = false;
#import "adaptive_gi.wgsl"

// Огни — та же uniform-раскладка, что в light.wgsl (group 0, bgl_frame_compute).
// point_lights is supplied by the shared triangle/proxy shading module.

// История RGB-сэмплов (rgb = сумма, a = счётчик). Ping-pong: кадр читает
// историю из `accum` (прошлый кадр) и пишет результат в `accum_out` — иначе
// один буфер и читался бы, и писался, и история оказывалась бы на два кадра
// устаревшей при репроекции по скорости за ОДИН кадр (рассинхрон).
@group(1) @binding(0) var<storage, read_write> accum: array<vec4f>;
@group(1) @binding(10) var<storage, read_write> accum_out: array<vec4f>;
// HDR-среднее для композита (тонмаппится в composite.wgsl, mode 17/18)
// и аддитивного применения непрямого света (indirect_apply.wgsl).
@group(1) @binding(2) var pt_display: texture_storage_2d<rgba16float, write>;

// GBuffer-приёмник для ветки непрямого освещения (mode ≠ 18):
// позиция из глубины, нормаль и albedo видимой поверхности.
@group(1) @binding(3) var g_depth: texture_depth_2d;
@group(1) @binding(4) var g_albedo_ao: texture_2d<f32>;
@group(1) @binding(5) var g_normal_rough: texture_2d<f32>;
// Сэмпл текущего кадра (выход cs_trace, вход cs_resolve). Хранится
// БУФЕРОМ, а не текстурой: wgpu запрещает читать и писать одну текстуру в
// одном кадре (STORAGE_WRITE_ONLY эксклюзивен), а storage-буфер читается
// индексами — и кламп 3×3 становится обычной адресацией.
// velocity — для репроекции истории.
@group(1) @binding(6) var<storage, read_write> pt_sample: array<vec4f>;
@group(1) @binding(7) var velocity_tex: texture_2d<f32>;
// Денойзнутый сэмпл кадра (выход цепочки cs_filter, всегда filter_b) —
// вход cs_resolve. Живёт отдельным буфером: фильтр-цепочка a↔b — царапина
// кадра, история накопителя её не касается.
@group(1) @binding(14) var<storage, read> pt_filtered: array<vec4f>;
// Раскладка ГРУППЫ ФИЛЬТРА (bgl_pt_filter, отдельная bind group; номера
// 15..20, чтобы не пересекаться с bgl_pt в том же @group(1)):
@group(1) @binding(15) var<storage, read> filter_in: array<vec4f>;
@group(1) @binding(16) var<storage, read_write> filter_out: array<vec4f>;
@group(1) @binding(17) var f_depth: texture_depth_2d;
@group(1) @binding(18) var f_albedo_ao: texture_2d<f32>;
@group(1) @binding(19) var f_normal_rough: texture_2d<f32>;
// x = шаг итерации à-trous (1/2/4/8; identity-слот не использует).
@group(1) @binding(20) var<uniform> filter_params: vec4f;
// Дисперсия истории ТОГО ЖЕ паритета (SVGF): σ² терма управляет шириной
// цветового edge-stop — шумный пиксель фильтруется широко, сошедшийся
// почти не трогается (ликвидирует подмешивание градиентов фиксированным
// ядром).
@group(1) @binding(21) var<storage, read> filter_sq_hist: array<vec4f>;
@group(1) @binding(22) var<storage, read> filter_mean_hist: array<vec4f>;
// Раскладка ГРУППЫ ПОСТ-ПОЛИРОВКИ (bgl_pt_post, после cs_resolve):
@group(1) @binding(23) var post_in: texture_2d<f32>;
@group(1) @binding(24) var post_out: texture_storage_2d<rgba16float, write>;
@group(1) @binding(25) var p_depth: texture_depth_2d;
@group(1) @binding(26) var p_albedo_ao: texture_2d<f32>;
@group(1) @binding(27) var p_normal_rough: texture_2d<f32>;
@group(1) @binding(28) var<uniform> post_params: vec4f;
// История глубины: глубина ПРОШЛОГО кадра (снимок g_depth в конце кадра —
// passes/pathtrace.rs). Валидация истории сравнивает глубину прошлого кадра
// в репроецированном пикселе: сравнение с текущим кадром не ловит
// дисокклюзию за движущимся объектом (под ним уже «виден» фон, проверка
// проходит всегда) — верификация фазы 5g показала шлейф-призрак за
// прыгающим кубом.
@group(1) @binding(11) var pt_depth_hist: texture_depth_2d;
// Материальная маска (R32U: бит 0 — декаль, биты 1..31 — хэш id объекта,
// mesh.wgsl). Текущий кадр — принимающий пиксель; прошлый (снимок rt.mask —
// passes/pathtrace.rs) — источник истории в репроецированном пикселе.
// Несовпадение id = чужая история: глубина+нормаль у силуэтов проходят
// (контакт «сфера-пол», скользящие грани), а объект — нет (silhouette-ghost).
@group(1) @binding(29) var g_mask: texture_2d<u32>;
@group(1) @binding(30) var pt_id_hist: texture_2d<u32>;
// Вторые моменты сэмплов (суммы квадратов; ping-pong синхронно с accum 0/10,
// тот же EMA-вес): var = E[X²] − E[X]² даёт σ распределения пикселя для
// статистического теста несовместимости истории (SVGF-style,
// frame.pt_temporal.w = число сигм).
@group(1) @binding(12) var<storage, read_write> sq_in: array<vec4f>;
@group(1) @binding(13) var<storage, read_write> sq_out: array<vec4f>;

const PT_WORKGROUP: u32 = 8u;
// Минимальный cos угла между нормалями принимающего пикселя и источника
// истории (см. проверку в cs_resolve): cos 36° ≈ 0.8.
const PT_TEMPORAL_NORMAL_MIN: f32 = 0.8;
// Первичный луч + бонсы (стекло съедает 2 на вход/выход + Шлик-отражения).
const MAX_BOUNCES: u32 = 4u;
// PI is supplied by proxy_shading.wgsl.
// Длина истории для «быстрых» пикселей (Frames By Velocity): число
// `frame_count_grazing` временного фильтра непрямого Unigine.
const PT_FAST_FRAMES: f32 = 4.0;
// Сколько кадров ПОДРЯД должен повториться статистический сдвиг, чтобы окно
// истории укоротилось. Одиночное превышение — файл-флай/шум (статика их
// переживает: шум независим между кадрами, серия случайных нарушений почти
// невозможна); устойчивый сдвиг (огонь уехал) повторяется каждый кадр.
const PT_OUTLIER_STREAK: f32 = 3.0;

// === PCG32 (webray, MIT) ====================================================

fn step_rng(state: u32) -> u32 {
    return state * 747796405u + 1u;
}

fn pcg32(state: ptr<function, u32>) -> u32 {
    let new_state = step_rng(*state);
    *state = new_state;
    let w1 = ((new_state >> ((new_state >> 28u) + 4u)) ^ new_state) * 277803737u;
    return (w1 >> 22u) ^ w1;
}

fn random_float(state: ptr<function, u32>) -> f32 {
    return f32(pcg32(state)) / 4294967295.0;
}

// Случайный единичный вектор (fuzz металла webray: reflect + roughness·u).
fn random_unit_vector(state: ptr<function, u32>) -> vec3f {
    let z = random_float(state) * 2.0 - 1.0;
    let phi = random_float(state) * 6.2831853;
    let r = sqrt(max(0.0, 1.0 - z * z));
    return vec3f(r * cos(phi), r * sin(phi), z);
}

// Косинус-сэмплинг полусферы (mirror pathtrace.rs cosine_hemisphere).
fn cosine_hemisphere(n: vec3f, state: ptr<function, u32>) -> vec3f {
    let r1 = random_float(state) * 6.2831853;
    let r2 = random_float(state);
    let r = sqrt(r2);
    let up = select(vec3f(0.0, 1.0, 0.0), vec3f(1.0, 0.0, 0.0), abs(n.y) > 0.9);
    let tangent = normalize(cross(up, n));
    let bitangent = cross(n, tangent);
    return normalize(
        tangent * (cos(r1) * r) + bitangent * (sin(r1) * r) + n * sqrt(1.0 - r2)
    );
}

// === webray: преломление и Шлик (RTIOW, MIT) ================================

// Снелл (webray.wgsl refract): uv — единичный падающий, n — единичная
// нормаль ПРОТИВ луча, etai_over_etat — отношение IOR.
fn dielectric_refract(uv: vec3f, n: vec3f, etai_over_etat: f32) -> vec3f {
    let cos_theta = min(dot(-uv, n), 1.0);
    let r_out_perp = etai_over_etat * (uv + cos_theta * n);
    let r_out_para = -sqrt(abs(1.0 - dot(r_out_perp, r_out_perp))) * n;
    return r_out_perp + r_out_para;
}

// Schlick reflectance (webray.wgsl): вероятность отражения вместо преломления.
fn schlick_reflectance(cosine: f32, refraction_ratio: f32) -> f32 {
    var r0 = (1.0 - refraction_ratio) / (1.0 + refraction_ratio);
    r0 = r0 * r0;
    return r0 + (1.0 - r0) * pow(1.0 - cosine, 5.0);
}

// === Сцена ==================================================================

struct PtHit {
    identity: u32, // exact analytic instance index in the current scene
    t: f32,
    n: vec3f,
    albedo: vec3f,
    emissive: vec3f,
    metal: f32,
    transmission: f32,
    roughness: f32,
    ior: f32,
}

// Ближайшее попадание по прокси-сцене; земля — такой же OBB-прокси своего
// инстанса (неявной плоскости y=0 больше нет — build_gi_scene).
// Прозрачные прокси (стекло): луч изнутри (ближний корень ≤ 0.01) бьёт в
// дальний корень — луч должен выйти наружу; нормаль при попадании изнутри
// разворачивается против луча (front_face-логика webray: eta и refract
// требуют нормаль навстречу).
fn hit_scene(ro: vec3f, rd: vec3f) -> PtHit {
    var hit_id: u32;
    let t = proxy_trace_id(ro, rd, &hit_id);
    return resolve_proxy_hit(ro, rd, t, hit_id);
}

// Shared by fused tracing and the staged proxy hit-resolution diagnostic.
fn resolve_proxy_hit(ro: vec3f, rd: vec3f, t: f32, hit_id: u32) -> PtHit {
    if (t < 0.0) {
        return PtHit(0u, -1.0, vec3f(0.0), vec3f(0.0), vec3f(0.0), 0.0, 0.0, 0.0, 1.0);
    }
    let mat = proxy_material(hit_id);
    let n = proxy_hit_normal(hit_id, ro + rd * t, rd);
    return PtHit(hit_id, t, n, mat.albedo_metal.rgb, mat.emissive.rgb, mat.albedo_metal.w,
        mat.emissive.w, mat.ext.x, mat.ext.y);
}

// === Интегратор (зеркало pathtrace.rs) ======================================

// Прямая подсветка точки попадания: emissive + NEE солнца + NEE огней +
// полусферный ambient. Общая для полного трассировщика и ветки непрямого
// света; surface — точка попадания.
fn direct_light(hit: PtHit, surface: vec3f) -> vec3f {
    return proxy_direct_light(ProxyHit(hit.t, hit.n, hit.albedo, hit.emissive, 0u), surface);
}

// Triangle transport uses the same scene/material API as GI and SSR.
// Face orientation is retained separately from the face-forward normal for IOR.
// One transport event shared by the megakernel and wavefront shade pass.
// RNG and ray-cone state are per path, independent of queue ordering.
fn pt_triangle_step(ray:ptr<function,Ray>,throughput:ptr<function,vec3f>,
                    radiance:ptr<function,vec3f>,state:ptr<function,u32>,
                    hit:TriangleHit,sun_scale:f32,kind:ptr<function,u32>,
                    shadow_mask:vec2u,precomputed:bool)->bool {
    if (hit.t<=0.0) {
        (*radiance)+=(*throughput)*selected_sky_radiance((*ray).direction,select(0.0, sun_scale, (*kind) != 1u));
        return false;
    }
    let surface=(*ray).origin+(*ray).direction*hit.t;
    var direction=(*ray).direction;
    if (hit.transmission>0.5) {
        *kind=3u;
        let ior=max(hit.ior,1.0001);
        let eta=select(ior,1.0/ior,hit.front_face);
        let n=hit.geometric_normal;
        let cosine=clamp(dot(-(*ray).direction,n),0.0,1.0);
        let sine=sqrt(max(0.0,1.0-cosine*cosine));
        if (eta*sine>1.0 || schlick_reflectance(cosine,eta)>random_float(state)) {
            direction=reflect((*ray).direction,n);
        } else {
            direction=dielectric_refract((*ray).direction,n,eta);
        }
        (*radiance)+=(*throughput)*hit.emissive;
    } else {
        (*radiance)+=(*throughput)*rt_direct_light_visibility(hit,surface,shadow_mask,precomputed);
        if (hit.shading_model>=1.5) { return false; }
        (*throughput)*=hit.albedo;
        if (hit.metallic>0.5) {
            *kind=2u;
            direction=normalize(reflect((*ray).direction,hit.normal)+hit.roughness*random_unit_vector(state));
            if (dot(direction,hit.geometric_normal)<=0.0) { return false; }
        } else {
            *kind=1u;
            direction=cosine_hemisphere(hit.normal,state);
            if (dot(direction,hit.geometric_normal)<=0.0) { return false; }
        }
    }
    let offset=select(-1.0,1.0,dot(direction,hit.geometric_normal)>=0.0);
    (*ray).origin=surface+hit.geometric_normal*(0.001*offset);
    (*ray).direction=normalize(direction);
    (*ray).cone_width=hit.cone_width;
    (*ray).cone_spread=max((*ray).cone_spread,0.25*hit.roughness);
    if (max((*throughput).x,max((*throughput).y,(*throughput).z))<0.01) { return false; }
    return true;
}

fn trace_triangle_path(ro0: vec3f, rd0: vec3f, state: ptr<function,u32>, budget:u32,
                       sun_scale:f32, initial_width:f32) -> vec3f {
    var ignored: TransportContact;
    return trace_triangle_link(ro0, rd0, state, budget, sun_scale, initial_width, &ignored);
}

fn trace_triangle_link(ro0: vec3f, rd0: vec3f, state: ptr<function,u32>, budget:u32,
                       sun_scale:f32, initial_width:f32, contact: ptr<function,TransportContact>) -> vec3f {
    let projection=frame.view_proj*frame.inv_view;
    let spread=1.0/max(1.0,abs(projection[1].y)*frame.viewport.y);
    var ray=Ray(ro0,normalize(rd0),RT_MIN_T,1e30,RT_GEOMETRY_MASK,initial_width,spread);
    var throughput=vec3f(1.0);
    var radiance=vec3f(0.0);
    var kind=0u;
    for (var bounce=0u; bounce<=budget; bounce+=1u) {
        let hit=trace_surface(ray);
        pt_audit_query(bounce, hit.t);
        if PT_TRANSPORT_LINKS && bounce == 0u && (*contact).collect_contact {
            (*contact).t = select(0.0, hit.t, hit.t > 0.0 && hit.shading_model < 0.25
                && hit.metallic <= 0.5 && hit.transmission <= 0.5 && all(hit.emissive == vec3f(0.0)));
            (*contact).albedo = hit.albedo;
            (*contact).material = transport_bsdf(hit.metallic, hit.roughness, 1u);
            // This is the cone that pt_triangle_step propagates on the next bounce.
            (*contact).cone = vec2f(hit.cone_width, max(ray.cone_spread, 0.25 * hit.roughness));
            (*contact).identity = vec3u(hit.object_id,hit.primitive);
            (*contact).normal = hit.normal;
            if transport_confirm(contact, ro0 + normalize(rd0) * hit.t) {
                return pt_sample[(*contact).candidate + 3u].rgb;
            }
        }
        if !pt_triangle_step(&ray,&throughput,&radiance,state,hit,sun_scale,&kind,vec2u(0u),false) {break;}
    }
    return radiance;
}

fn trace_path(ro0: vec3f, rd0: vec3f, state: ptr<function, u32>) -> vec3f {
    if (rt_enabled()) { return trace_triangle_path(ro0,rd0,state,MAX_BOUNCES,1.0,0.0); }
    var ro = ro0;
    var rd = rd0;
    var throughput = vec3f(1.0);
    var radiance = vec3f(0.0);

    var show_sun_disk = true;
    for (var bounce = 0u; bounce <= MAX_BOUNCES; bounce++) {
        let hit = hit_scene(ro, rd);
        pt_audit_query(bounce, hit.t);
        if (hit.t < 0.0) {
            // Diffuse paths already estimate the direct sun.
            radiance += throughput * selected_sky_radiance(rd, select(0.0, 1.0, show_sun_disk));
            break;
        }

        let surface = ro + rd * hit.t;

        // Диэлектрик (webray): луч проходит насквозь — direct_light не
        // добавляется, аттенюация белая. η = 1/ior при входе, ior при выходе
        // (нормаль уже развёрнута против луча — front_face из знака dot).
        // TIR или Шлик → зеркало, иначе преломление. Самопересечение
        // отсекает min_t = 0.01 в proxy_trace (аналог Interval(0.001) webray).
        if (hit.transmission > 0.5) {
            show_sun_disk = true;
            let unit_rd = normalize(rd);
            let eta = select(1.0 / hit.ior, hit.ior, dot(unit_rd, hit.n) > 0.0);
            let cos_theta = min(dot(-unit_rd, hit.n), 1.0);
            let sin_theta = sqrt(max(0.0, 1.0 - cos_theta * cos_theta));
            let cannot_refract = eta * sin_theta > 1.0;
            let refl_prob = schlick_reflectance(cos_theta, eta);
            if (cannot_refract || refl_prob > random_float(state)) {
                rd = reflect(unit_rd, hit.n);
            } else {
                rd = dielectric_refract(unit_rd, hit.n, eta);
            }
            ro = surface;
            continue;
        }

        radiance += throughput * direct_light(hit, surface);

        // Бонс: металл — зеркало с fuzz (webray: reflect + roughness·random_unit),
        // диффуз — косинус (cosθ/π · PDF cosθ/π = 1).
        show_sun_disk = hit.metal > 0.5;
        if (hit.metal > 0.5) {
            throughput *= hit.albedo;
            let reflected = reflect(normalize(rd), hit.n);
            rd = normalize(reflected + hit.roughness * random_unit_vector(state));
            ro = surface + hit.n * 0.01;
        } else {
            throughput *= hit.albedo;
            rd = cosine_hemisphere(hit.n, state);
            ro = surface + hit.n * 0.01;
        }
        if (max(throughput.x, max(throughput.y, throughput.z)) < 0.01) {
            break;
        }
    }
    return radiance;
}

// Непрямое освещение (webray-style MC, отдельно от SSRTGI): один
// косинус-бонс от видимой поверхности; оставшийся бюджет бонсов честно
// трассируется trace_path (стекло пропускает свет, металл зеркалит),
// промах — небо (часть небесного света приходит косвенно).
// Результат = albedo × радианс (cosθ/π · PDF cosθ/π = 1). 1 сэмпл/кадр,
// накопление — в cs_main.
// Первый отскок — PT_INDIRECT_RAYS независимых косинус-лучей: при 1 луче
// пиксель ловит «небо vs прокси» размахом ±100% (искры в Indirect-виде),
// N независимых лучей режут σ в √N ценой N трассировок. Дорога только
// indirect-ветке; камерная ветка PathTrace не трогается (там копит сам
// накопитель).
const PT_INDIRECT_RAYS: u32 = 4u;
fn indirect_term(pos: vec3f, n: vec3f, albedo: vec3f, state: ptr<function, u32>) -> vec3f {
    let bounce = max(MAX_BOUNCES, 1u) - 1u;
    var sum = vec3f(0.0);
    for (var i = 0u; i < PT_INDIRECT_RAYS; i++) {
        let dir = cosine_hemisphere(n, state);
        sum += trace_path_budget(pos + n * 0.01, dir, state, bounce);
    }
    return albedo * (sum / f32(PT_INDIRECT_RAYS));
}

// Трасса с ограниченным бюджетом бонсов (indirect-ветка не должна сходить
// с ума по цене — ядро то же, что у камеры).
fn trace_path_budget(ro0: vec3f, rd0: vec3f, state: ptr<function, u32>, budget: u32) -> vec3f {
    var ignored: TransportContact;
    return trace_path_link(ro0, rd0, state, budget, &ignored);
}

// One analytical bounce, shared by fused production WebRay and its staged profiler.
fn pt_proxy_indirect_step(ro: ptr<function,vec3f>, rd: ptr<function,vec3f>,
        throughput: ptr<function,vec3f>, radiance: ptr<function,vec3f>,
        state: ptr<function,u32>, hit: PtHit) -> bool {
    if (hit.t < 0.0) {
        // Без солнечного диска (sun_scale = 0): прямое солнце уже
        // добавлено NEE на каждом отскоке — диск в промахе это двойной
        // учёт И главный файрфлай indirect-терма (редкий луч в диск
        // pow(ca,420)*24 = белая искра). Небесный градиент и гало
        // остаются — это корректный небесный свет.
        (*radiance) += (*throughput) * selected_sky_radiance((*rd), 0.0);
        return false;
    }
    let surface = (*ro) + (*rd) * hit.t;
    if (hit.transmission > 0.5) {
        let unit_rd = normalize((*rd));
        let eta = select(1.0 / hit.ior, hit.ior, dot(unit_rd, hit.n) > 0.0);
        let cos_theta = min(dot(-unit_rd, hit.n), 1.0);
        let sin_theta = sqrt(max(0.0, 1.0 - cos_theta * cos_theta));
        let cannot_refract = eta * sin_theta > 1.0;
        let refl_prob = schlick_reflectance(cos_theta, eta);
        if (cannot_refract || refl_prob > random_float(state)) {
            (*rd) = reflect(unit_rd, hit.n);
        } else {
            (*rd) = dielectric_refract(unit_rd, hit.n, eta);
        }
        (*ro) = surface;
        return true;
    }
    (*radiance) += (*throughput) * direct_light(hit, surface);
    if (hit.metal > 0.5) {
        (*throughput) *= hit.albedo;
        let reflected = reflect(normalize((*rd)), hit.n);
        (*rd) = normalize(reflected + hit.roughness * random_unit_vector(state));
        (*ro) = surface + hit.n * 0.01;
    } else {
        (*throughput) *= hit.albedo;
        (*rd) = cosine_hemisphere(hit.n, state);
        (*ro) = surface + hit.n * 0.01;
    }
    if (max((*throughput).x, max((*throughput).y, (*throughput).z)) < 0.01) {
        return false;
    }
    return true;
}

fn trace_path_link(ro0: vec3f, rd0: vec3f, state: ptr<function, u32>, budget: u32,
                   contact: ptr<function,TransportContact>) -> vec3f {
    if (rt_enabled()) {
        let projection=frame.view_proj*frame.inv_view;
        let width=abs((frame.view*vec4f(ro0,1.0)).z)/max(1.0,abs(projection[1].y)*frame.viewport.y);
        return trace_triangle_link(ro0,rd0,state,budget,0.0,width,contact);
    }
    var ro = ro0;
    var rd = rd0;
    var throughput = vec3f(1.0);
    var radiance = vec3f(0.0);

    for (var bounce = 0u; bounce <= budget; bounce++) {
        let hit = hit_scene(ro, rd);
        pt_audit_query(bounce, hit.t);
        if PT_TRANSPORT_LINKS && bounce == 0u && (*contact).collect_contact {
            (*contact).t = select(0.0, hit.t, hit.t > 0.0
                && hit.metal <= 0.5 && hit.transmission <= 0.5 && all(hit.emissive == vec3f(0.0)));
            (*contact).albedo = hit.albedo;
            (*contact).material = transport_bsdf(hit.metal, hit.roughness, 0u);
            (*contact).cone = vec2f(0.0); // the analytical proxy does not sample mips
            (*contact).identity = vec3u(hit.identity,0u,0u);
            (*contact).normal = hit.n;
            if transport_confirm(contact, ro0 + rd0 * hit.t) {
                return pt_sample[(*contact).candidate + 3u].rgb;
            }
        }
        if !pt_proxy_indirect_step(&ro, &rd, &throughput, &radiance, state, hit) { break; }
    }
    return radiance;
}

// Сэмпл-генератор: один трассированный сэмпл в pt_raw. Накопления здесь нет.
@compute @workgroup_size(PT_WORKGROUP, PT_WORKGROUP)
fn cs_trace(@builtin(global_invocation_id) gid: vec3u) {
    let dims = vec2u(textureDimensions(pt_display));
    if (gid.x >= dims.x || gid.y >= dims.y) {
        return;
    }
    let px = vec2u(gid.xy);

    // Сид PCG32: пиксель + кадр (каждый кадр — новый квази-МК сэмпл).
    var rng: u32 = (px.x * 1973u + px.y * 9277u + u32(frame.shadows.y + 0.5) * 26699u) | 1u;

    // Ветка по режиму: 18 (PathTrace) — полный трассировщик от камеры;
    // остальные режимы — непрямое освещение от видимой поверхности
    // (аддитивно в LightBuffer через indirect_apply.wgsl).
    var radiance: vec3f;
    var status = 1.0;
    let base = dims.x * dims.y;
    var config = vec4f(0.0);
    if (PT_TRANSPORT_LINKS || PT_ADAPTIVE_GI) && arrayLength(&pt_sample) > base {
        config = pt_sample[base];
        if config.w != 0.0 { status = 0.0; }
    }
    if (u32(frame.params.y + 0.5) == 18u) {
        // Камерный луч с джиттером ±0.5 текселя (sample_square из webray).
        let jitter = vec2f(random_float(&rng), random_float(&rng)) - vec2f(0.5);
        let uv = (vec2f(px) + jitter) / vec2f(dims);
        let ndc = vec2f(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
        let near_clip = frame.inv_view_proj * vec4f(ndc, 0.0, 1.0);
        let near_p = near_clip.xyz / near_clip.w;
        let far_clip = frame.inv_view_proj * vec4f(ndc, 1.0, 1.0);
        let far_p = far_clip.xyz / far_clip.w;
        radiance = trace_path(near_p, normalize(far_p - near_p), &rng);
    } else {
        let depth = textureLoad(g_depth, vec2i(px), 0);
        if (depth >= 1.0) {
            // Sky cannot own a receiver. Clear the stamp even at the 20-bit wrap.
            if PT_ADAPTIVE_GI && config.z > 0.0 {
                pt_sample[agi_addr(dims, px, u32(config.x)) + 2u] = vec4f(0.0);
            }
            if PT_TRANSPORT_LINKS && config.z > 0.0 && all((px & vec2u(3u)) == vec2u(0u)) {
                let slot = (px.x & 7u) / 4u + 2u * ((px.y & 7u) / 4u);
                pt_sample[transport_record(dims, px / 8u, slot, u32(config.x) & 1u)] = vec4f(0.0);
            }
            radiance = vec3f(0.0); // небо — непрямого вклада нет
        } else {
            // Центр текселя (без джиттера — точка приёмника стабильна по кадрам).
            let uv = (vec2f(px) + vec2f(0.5)) / vec2f(dims);
            let world = world_pos(uv, depth);
            let g0 = textureLoad(g_albedo_ao, vec2i(px), 0);
            let g1 = textureLoad(g_normal_rough, vec2i(px), 0);
            let n = g1_normal_world(g1);
            if PT_ADAPTIVE_GI && config.z > 0.0 {
                let estimate = agi_indirect(px, dims, world, n, g0.rgb, &rng, config);
                radiance = estimate.rgb;
                if config.w != 0.0 { status = estimate.w; }
            } else if PT_TRANSPORT_LINKS && config.z > 0.0 {
                let sampled = transport_indirect(px, dims, world, n, g0.rgb, &rng, config);
                radiance = sampled.rgb;
                if config.w != 0.0 { status = sampled.w; }
            } else {
                radiance = indirect_term(world, n, g0.rgb, &rng);
                if config.w != 0.0 { status = select(3.0, 20.0, PT_ADAPTIVE_GI); }
            }
        }
    }
    if (any(!(abs(radiance) < vec3f(1.0e30)))) {
        // Защита от битых лучей. Ловит не только NaN (x != x), но и Inf:
        // бесконечность проходит NaN-проверку, доживает до накопителя и в
        // EMA-арифметике (Inf−Inf в дисперсии, Inf·keep с keep=0) рождает
        // NaN, который живёт в накопителе вечно, а блум раздувает пиксель
        // в чёрный блок (тайлы при выключенном денойзе).
        radiance = vec3f(0.0);
    }
    pt_sample[px.y * dims.x + px.x] = vec4f(radiance, status);
    // Diagnostic-only draw: the sample is counters, NOT a color or timing oracle.
    if PT_AUDIT_PAGE == 1u { pt_sample[px.y * dims.x + px.x] = vec4f(pt_audit_work); }
    if PT_AUDIT_PAGE == 2u { pt_sample[px.y * dims.x + px.x] = vec4f(pt_audit_rays); }
    if PT_AUDIT_PAGE == 3u { pt_sample[px.y * dims.x + px.x] = vec4f(pt_audit_proxy); }
}

// === Пространственный денойз (à-trous, порядок Unigine «денойз → temporal») =

// Edge-avoiding вейвлет Dammertz et al. 2010: разреженное гауссово ядро 5×5
// с шагом 1/2/4/8 (4 итерации ≈ радиус 15 при ~25 чтениях на пиксель).
// Фильтруется ТЕРМ = радианс / albedo, результат ремодулируется на albedo
// ЦЕНТРА: альбедо-края (шахматка пола) остаются резкими по построению, а
// шум освещения сглаживается тапами с обеих сторон альбедо-границы. Веса
// тапа: гаусс × нормаль × глубина; цветовой edge-stop на 1-spp данных
// СОЗНАТЕЛЬНО слабый (×1, не ×10): жёсткий порог заблокировал бы смешивание
// почти всех тапов (шум освещения — это размах ±100% сэмпла), и фильтр
// выродился бы в identity. Файрфлаи термина клампятся коленом 6.0 (как
// KNEE_CEILING в gi_trace). Небо (depth ≥ 1) детерминировано — копируется.
// Флаг frame.shadows.w = 0 → identity-копия (A/B и выключение).
fn cs_filter_atrous(px: vec2i, idx: u32, dims: vec2u) {
    if (frame.shadows.w < 0.5) {
        filter_out[idx] = filter_in[idx];
        return;
    }
    let depth_c = textureLoad(f_depth, px, 0);
    if (depth_c >= 1.0) {
        filter_out[idx] = filter_in[idx]; // небо: без фильтра
        return;
    }
    let z_c = linear_depth(depth_c);
    let alb_c = max(textureLoad(f_albedo_ao, px, 0).rgb, vec3f(0.02));
    let n_c = g1_normal_world(textureLoad(f_normal_rough, px, 0));
    let term_c = clamp(filter_in[idx].rgb / alb_c, vec3f(0.0), vec3f(6.0));
    // Id-хэш центрального пикселя (биты 1..31 маски): тап по другому объекту
    // не примешиваем — усреднение радианса чужой поверхности размазывает
    // силуэт (классический edge-stop SVGF по сегментации).
    let id_c = textureLoad(g_mask, px, 0).x >> 1u;

    // Дисперсия терма из истории того же паритета (SVGF): E[X²]−μ², в
    // единицах терма (цвет / albedo²≈). Широта цветового веса = 1/(σ²+ε):
    // сошедшийся пиксель (σ²→0) не смешивается ни с кем — фиксированное
    // ядро больше не подмешивает градиенты освещения (bias этапа A);
    // шумный — фильтруется на всю ширину ядра.
    let hist = filter_mean_hist[idx];
    let hsq = filter_sq_hist[idx];
    let hw = max(hist.w, 1.0);
    let var_c = max(hsq.rgb / hw - (hist.rgb / hw) * (hist.rgb / hw), vec3f(0.0));
    // A changed global transport epoch must not retain old lighting variance
    // either. Pass the reset bit along the existing spatial scratch alpha;
    // only the first pass binds the raw buffer/header. No stale RGB is read.
    var reset_filter = false;
    if PT_ADAPTIVE_GI {
        if i32(filter_params.x) == 1 {
            let count = dims.x * dims.y;
            if arrayLength(&filter_in) > count {
                let ctl = filter_in[count];
                reset_filter = ctl.z < 0.0 || (ctl.z > 0.0 && ctl.y == 0.0);
            }
        } else {
            reset_filter = filter_in[idx].w < 0.0;
        }
    }
    let sigma2_color = select(dot(var_c, vec3f(1.0)) / 3.0, 0.0, reset_filter);
    let alb2 = max(dot(alb_c, alb_c) / 3.0, 1e-4);
    let inv_sigma2 = 1.0 / (sigma2_color / alb2 + 1e-2);

    let step_i = i32(filter_params.x);
    var g = array<f32, 5>(0.0625, 0.25, 0.375, 0.25, 0.0625);
    var acc = vec3f(0.0);
    var wsum = 0.0;
    for (var dy = -2; dy <= 2; dy++) {
        for (var dx = -2; dx <= 2; dx++) {
            let q = px + vec2i(vec2i(dx, dy) * step_i);
            if (any(q < vec2i(0)) || any(q >= vec2i(dims))) {
                continue;
            }
            let d_t = textureLoad(f_depth, q, 0);
            if (d_t >= 1.0) {
                continue; // тап по небу к геометрии не примешиваем
            }
            let w_depth = 1.0 - clamp(abs(linear_depth(d_t) - z_c) / (0.15 * z_c), 0.0, 1.0);
                let n_t = g1_normal_world(textureLoad(f_normal_rough, q, 0));
            let w_norm = pow(max(dot(n_c, n_t), 0.0), 2.0);
            let w_id = select(0.0, 1.0, (textureLoad(g_mask, q, 0).x >> 1u) == id_c);
            let qidx = u32(q.y) * dims.x + u32(q.x);
            let alb_t = max(textureLoad(f_albedo_ao, q, 0).rgb, vec3f(0.02));
            let term_t = clamp(filter_in[qidx].rgb / alb_t, vec3f(0.0), vec3f(6.0));
            let w_color = exp(-length(term_t - term_c) * inv_sigma2);
            let w = g[u32(dx + 2)] * g[u32(dy + 2)] * w_depth * w_norm * w_id * w_color;
            if (w > 1e-5) {
                acc += term_t * w;
                wsum += w;
            }
        }
    }
    var term = select(term_c, acc / wsum, wsum > 1e-4);
    var out = alb_c * term;
    if (any(out != out)) {
        out = filter_in[idx].rgb; // NaN-защита
    }
    filter_out[idx] = vec4f(out, select(1.0, -1.0, reset_filter));
}

@compute @workgroup_size(PT_WORKGROUP, PT_WORKGROUP)
fn cs_filter(@builtin(global_invocation_id) gid: vec3u) {
    let dims = vec2u(textureDimensions(f_depth));
    if (gid.x >= dims.x || gid.y >= dims.y) {
        return;
    }
    cs_filter_atrous(vec2i(gid.xy), gid.y * dims.x + gid.x, dims);
}

// Пост-полировка (после cs_resolve): та же à-trous механика над НАКОПЛЕННЫМ
// HDR-кадром (pt_display → pol_a → pol_b, шаги 4 и 8) — дочищает остаточный
// шум. Дисперсии для адаптивного веса после накопления нет, поэтому веса
// геометрические + слабый цветовой на терме (та же демодуляция/ремодуляция).
fn cs_filter_display_atrous(px: vec2i, dims: vec2u) {
    let depth_c = textureLoad(p_depth, px, 0);
    let in_c = textureLoad(post_in, px, 0).rgb;
    if (depth_c >= 1.0) {
        textureStore(post_out, px, vec4f(in_c, 1.0)); // небо: копия
        return;
    }
    let z_c = linear_depth(depth_c);
    let alb_c = max(textureLoad(p_albedo_ao, px, 0).rgb, vec3f(0.02));
    let n_c = g1_normal_world(textureLoad(p_normal_rough, px, 0));
    let term_c = clamp(in_c / alb_c, vec3f(0.0), vec3f(6.0));

    let step_i = i32(post_params.x);
    var g = array<f32, 5>(0.0625, 0.25, 0.375, 0.25, 0.0625);
    var acc = vec3f(0.0);
    var wsum = 0.0;
    for (var dy = -2; dy <= 2; dy++) {
        for (var dx = -2; dx <= 2; dx++) {
            let q = px + vec2i(vec2i(dx, dy) * step_i);
            if (any(q < vec2i(0)) || any(q >= vec2i(dims))) {
                continue;
            }
            let d_t = textureLoad(p_depth, q, 0);
            if (d_t >= 1.0) {
                continue;
            }
            let w_depth = 1.0 - clamp(abs(linear_depth(d_t) - z_c) / (0.15 * z_c), 0.0, 1.0);
            let n_t = g1_normal_world(textureLoad(p_normal_rough, q, 0));
            let w_norm = pow(max(dot(n_c, n_t), 0.0), 2.0);
            let alb_t = max(textureLoad(p_albedo_ao, q, 0).rgb, vec3f(0.02));
            let in_t = textureLoad(post_in, q, 0).rgb;
            let term_t = clamp(in_t / alb_t, vec3f(0.0), vec3f(6.0));
            let w_color = exp(-length(term_t - term_c));
            let w = g[u32(dx + 2)] * g[u32(dy + 2)] * w_depth * w_norm * w_color;
            if (w > 1e-5) {
                acc += term_t * w;
                wsum += w;
            }
        }
    }
    var term = select(term_c, acc / wsum, wsum > 1e-4);
    var out = alb_c * term;
    if (any(out != out)) {
        out = in_c;
    }
    textureStore(post_out, px, vec4f(out, 1.0));
}

@compute @workgroup_size(PT_WORKGROUP, PT_WORKGROUP)
fn cs_filter_display(@builtin(global_invocation_id) gid: vec3u) {
    let dims = vec2u(textureDimensions(post_out));
    if (gid.x >= dims.x || gid.y >= dims.y) {
        return;
    }
    cs_filter_display_atrous(vec2i(gid.xy), dims);
}

// === Временной накопитель (структура Unigine: у эффекта свой TAA) ===========

// Пиксельная скорость (в пикселях экрана) из velocity-буфера: magnitude
// NDC-дельты, пересчитанная в пиксели. Небо velocity не пишет — считаем
// движение камерой (parallax по prev_view_proj), это делает resolve.
fn velocity_px(px: vec2i) -> f32 {
    let dims = vec2i(textureDimensions(g_depth));
    if (any(px < vec2i(0)) || any(px >= dims)) {
        return 1e9;
    }
    let v = textureLoad(velocity_tex, px, 0).xy;
    return length(v * 0.5 * vec2f(dims));
}

@compute @workgroup_size(PT_WORKGROUP, PT_WORKGROUP)
fn cs_resolve(@builtin(global_invocation_id) gid: vec3u) {
    let dims = vec2u(textureDimensions(pt_display));
    if (gid.x >= dims.x || gid.y >= dims.y) {
        return;
    }
    let px = vec2i(gid.xy);
    let uv = (vec2f(gid.xy) + vec2f(0.5)) / vec2f(dims);

    let idx = gid.y * dims.x + gid.x;
    // Санитизация свежего сэмпла: не-finite (NaN/Inf) — ноль (см. cs_trace).
    var cur = pt_filtered[idx].rgb; // выход денойза (cs_filter), не сырой сэмпл
    if (any(!(abs(cur) < vec3f(1.0e30)))) {
        cur = vec3f(0.0);
    }
    // The adaptive estimator already accumulated fresh MC samples. Feeding it
    // through another temporal EMA would double filter the same samples and
    // leak stale energy after a receiver/lighting epoch changed. Keep the
    // conventional history warm with just the current filtered estimate.
    if PT_ADAPTIVE_GI && arrayLength(&pt_sample) > dims.x * dims.y {
        let ctl = pt_sample[dims.x * dims.y];
        let epoch_reset = ctl.z < 0.0 || (ctl.z > 0.0 && ctl.y == 0.0);
        var used_prior = false;
        var estimated_variance = vec3f(0.0);
        if ctl.z > 0.0 {
            let at = agi_addr(dims, gid.xy, u32(ctl.x));
            let moments = pt_sample[at+2u];
            let fresh_history = pt_sample[at+1u];
            // All no-prior receivers launch exactly four rays (including
            // rejected/no-ID/cold receivers). Only accepted estimates have
            // effective mass >4. This condition is independent of diagnostics.
            used_prior = pt_sample[at].w > 0.0 && moments.w == ctl.x+1.0
                && fresh_history.w > f32(PT_INDIRECT_RAYS);
            if used_prior {
                let y = agi_luma(fresh_history.rgb);
                let albedo = textureLoad(g_albedo_ao, px, 0).rgb;
                estimated_variance = albedo*albedo*(max(0.0,moments.z-y*y)/fresh_history.w);
            }
        }
        // A rejected receiver is an *independent* original four-ray sample,
        // not an already integrated estimate. It must keep the original
        // geometry-validated denoiser, except across global epoch changes.
        if used_prior || epoch_reset {
            accum_out[idx] = vec4f(cur, 1.0);
            // Negative streak tags an already-integrated source: if a later
            // frame falls back, never inject that source into its independent
            // EMA. The spatial denoiser still sees a measured variance.
            sq_out[idx] = vec4f(cur * cur + estimated_variance, select(0.0,-1.0,used_prior));
            textureStore(pt_display, px, vec4f(cur, 1.0));
            return;
        }
    }
    let prev_here = accum[idx];

    // Кап истории и пороги — из frame.pt_temporal (числа Unigine).
    let max_frames = frame.pt_temporal.x;

    // temporal выключен (GRAPHON_PT_TEMPORAL=0) — ПРЕЖНЕЕ поведение движка:
    // накопление в том же пикселе без репроекции, полный сброс по
    // frame.shadows.z (тогда он взводится движением камеры, см. stage.rs).
    if (max_frames <= 0.5) {
        // Не-finite в накопителе (наследие битого сэмпла) = полный сброс
        // пикселя: EMA из Inf/NaN не вылечивается.
        let poisoned = any(!(abs(prev_here.rgb) < vec3f(1.0e30))) || !(abs(prev_here.w) < 1.0e30);
        let reset = frame.shadows.z > 0.5 || poisoned;
        let c = select(u32(prev_here.w + 0.5) + 1u, 1u, reset);
        let sum_prev = select(prev_here.rgb + cur, cur, reset);
        accum_out[idx] = vec4f(sum_prev, f32(c));
        textureStore(pt_display, px, vec4f(sum_prev / f32(c), 1.0));
        return;
    }
    let depth_thr = frame.pt_temporal.y;
    let vel_thr = frame.pt_temporal.z;
    // .w — резерв (был margin цветового клампа; кламп снят, см. ниже).

    // --- Репроекция истории: velocity для геометрии, prev_view_proj — иначе --
    let depth = textureLoad(g_depth, px, 0);
    let z_here = select(0.0, linear_depth(depth), depth < 1.0);

    var prev_px = vec2i(-1);
    if (depth < 1.0) {
        // Непрозрачная геометрия: ndc_prev = ndc_now − velocity (как taa.wgsl).
        let ndc = vec2f(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
        let ndc_prev = ndc - textureLoad(velocity_tex, px, 0).xy;
        let uv_prev = vec2f(ndc_prev.x * 0.5 + 0.5, 0.5 - ndc_prev.y * 0.5);
        prev_px = vec2i(uv_prev * vec2f(dims));
    } else {
        // Небо: репроекция дальней точки камерой прошлого кадра.
        let world = world_pos(uv, 1.0);
        let pc = frame.prev_view_proj * vec4f(world, 1.0);
        if (pc.w > 0.0) {
            let p = pc.xyz / pc.w;
            let uv_prev = vec2f(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
            prev_px = vec2i(uv_prev * vec2f(dims));
        }
    }

    // Валидация истории (Unigine: information lost).
    //
    // Сравнивать глубины «в лоб» нельзя: репроекция дрожания TAA попадает на
    // СОСЕДНИЙ пиксель, а на склоне/вдали глубина соседа законно отличается
    // на десятки процентов — наивный относительный порог 0.1 выбивал там
    // валидную историю (пол под скользящим углом шумел), а у неба глубина 0
    // отвергала историю всегда. Поэтому: (1) небо — отдельный класс (смена
    // класса = разрыв; небо↔небо валидно); (2) допуск растёт со скоростью
    // пикселя: чем больше сдвиг репроекции, тем больше ожидаемая разница.
    var history_valid = prev_here.w >= 0.5;
    // История берётся по РЕПРОЕЦИРОВАННОМУ пикселю (иначе в движении это
    // история чужой точки поверхности: валидация проходила, а значение —
    // нет). Здесь же — фолбэк на текущий пиксель. Второй момент читается из
    // того же репроецированного пикселя (окно σ совпадает с окном среднего).
    var prev = prev_here;
    var prev_sq = sq_in[idx];
    if (history_valid) {
        let in_screen = all(prev_px >= vec2i(0)) && all(prev_px < vec2i(dims));
        if (!in_screen) {
            history_valid = false;
        } else {
            // Глубина ПРОШЛОГО кадра в репроецированном пикселе (information
            // lost). Она ровно та глубина, которую «видела» история: если там
            // стоял другой объект (дисокклюзия за движущимся кубом), разрыв
            // замечен и история сброшена. Глубина ТЕКУЩЕГО кадра здесь не
            // годится — фон за объектом уже «виден», проверка всегда проходит,
            // и живёт шлейф-призрак. d >= 1.0 — небо в прошлом кадре.
            let d_prev = textureLoad(pt_depth_hist, prev_px, 0);
            let z_prev = select(0.0, linear_depth(d_prev), d_prev < 1.0);
            let cur_sky = z_here <= 0.0;
            let prev_sky = z_prev <= 0.0;
            if (cur_sky != prev_sky) {
                history_valid = false; // небо ↔ геометрия = настоящий разрыв
            } else if (!cur_sky) {
                let vel = min(velocity_px(px), 32.0);
                let tol = depth_thr * z_here * (1.0 + vel);
                if (abs(z_prev - z_here) > tol) {
                    history_valid = false;
                }
                // Нормаль источника истории против принимающего пикселя
                // (обе — текущего кадра, прокси прошлой рамки): у контуров
                // «сфера на полу» глубины у контакта близки, и допуск
                // (1+vel) пропускал ЧУЖУЮ историю — цветной ореол вокруг
                // силуэтов при орбите. Большой угол между нормалями =
                // другая поверхность, истории там быть не может. Мелкие
                // объекты (нормаль меняется > порога на пиксель) теряют
                // историю — цена: чуть больше шума, призрака нет.
                let n_here = g1_normal_world(textureLoad(g_normal_rough, px, 0));
                let n_prev = g1_normal_world(textureLoad(g_normal_rough, prev_px, 0));
                if (dot(n_here, n_prev) < PT_TEMPORAL_NORMAL_MIN) {
                    history_valid = false;
                }
                // Хэш объекта источника истории против принимающего пикселя
                // (маска текущего кадра, биты 1..31): последний рубеж против
                // silhouette-ghost — пара «глубина+нормаль» у контактов и
                // скользящих граней проходит, а смена объекта — нет. Под
                // декалью (бит 0) id-часть 0 у обоих кадров — консистентно,
                // история живёт, пока декаль стоит на месте.
                let id_here = textureLoad(g_mask, px, 0).x >> 1u;
                let id_prev = textureLoad(pt_id_hist, prev_px, 0).x >> 1u;
                if (id_here != id_prev) {
                    history_valid = false;
                }
            }
            if (history_valid) {
                let ridx = u32(prev_px.y) * dims.x + u32(prev_px.x);
                prev = accum[ridx];
                prev_sq = sq_in[ridx];
                // История с не-finite значением (наследие до finite-защиты
                // cs_trace) недействительна: EMA из Inf/NaN не вылечивается,
                // а вечно чёрный пиксель хуже потери одного кадра истории.
                if (any(!(abs(prev.rgb) < vec3f(1.0e30))) || !(abs(prev.w) < 1.0e30)
                    || (PT_ADAPTIVE_GI && prev_sq.w < 0.0)) {
                    history_valid = false;
                }
            }
            // (Скорость пикселя сама по себе историю НЕ сбрасывает:
            // репроекция по velocity точна для статики даже при быстрой
            // камере. Она лишь укорачивает историю — см. frame_cap.)
        }
    }

    // Unigine «Frames By Velocity»: быстрое движение не рвёт историю, а
    // укорачивает её (быстрый пиксель → меньше кадров, чтобы не смазать).
    let fast = velocity_px(px) > vel_thr;
    let frame_cap = select(max_frames, PT_FAST_FRAMES, fast);

    // --- Статистическая несовместимость истории (SVGF-style) ----------------
    //
    // Цветовой кламп окрестности (Unigine color clamping) здесь СОЗНАТЕЛЬНО
    // не делается: кламп к диапазону шумного 1-сэмпла смещает матожидание
    // (E[clamp(X)] ≠ E[X]) — A/B статики давал 12.6% RMSE. Вместо клампа
    // ЗНАЧЕНИЯ — детектор СМЕНЫ РАСПРЕДЕЛЕНИЯ: свежий сэмпл c против среднего
    // истории h и её σ (из накопленного E[X²], то же окно). Сдвиг > k·σ_h,
    // повторённый PT_OUTLIER_STREAK кадров ПОДРЯД (счётчик серии в sq.w),
    // означает смену распределения — окно укорачивается до PT_FAST_FRAMES, и
    // EMA забывает источник за несколько кадров. Значение при этом НЕ
    // клампится: статика (шум независим между кадрами, серия случайных
    // нарушений почти невозможна) сходится unbiased, как и без теста.
    //
    // ВНИМАНИЕ: тест ВЫКЛЮЧЕН по умолчанию (k = 0), и это измеренный
    // результат, а не заглушка (см. docs/RENDER_PIPELINE.md §7). Детектор
    // честен для статики и ловит КРУПНЫЕ скачки радианса, но шлейф
    // ДВИЖУЩЕГОСЯ ОГНЯ — сдвиг ~1·σ_h на фоне файлфлай-хвостов 1-spp
    // Монте-Карло: порог, который его видит, рвёт статические границы теней
    // (сдвиг среднего окрестности там доходит до 2.9·σ_n), порог, который
    // бережёт статику, шлейф пропускает. Обе версии (пространственная по
    // 3×3-окрестности и временная) измерены в фазе 5g. Разделить сдвиг и шум
    // без пространственного ДЕНОЙЗА свежего кадра (то, что у Unigine стоит
    // ПЕРЕД temporal-фильтром) статистически невозможно.
    let outlier_k = frame.pt_temporal.w;
    var keep = select(0.0, min(prev.w, frame_cap - 1.0), history_valid);
    // Серия нарушений хранится в sq.w (ping-pong синхронно с историей).
    var streak = 0.0;
    if (history_valid && outlier_k > 0.5) {
        let hist_avg = prev.rgb / max(prev.w, 1.0);
        let sq_avg = prev_sq.rgb / max(prev.w, 1.0);
        let var_h = max(sq_avg - hist_avg * hist_avg, vec3f(0.0));
        let sigma_h = sqrt(dot(var_h, vec3f(1.0)) / 3.0);
        // Абсолютный пол: у детерминированных пикселей σ → 0, а c и h
        // совпадают только с точностью флоата.
        let eps = 1e-3 * (1.0 + dot(hist_avg, vec3f(1.0)) / 3.0);
        if (length(cur - hist_avg) > outlier_k * sigma_h + eps) {
            streak = prev_sq.w + 1.0;
            if (streak >= PT_OUTLIER_STREAK) {
                keep = min(keep, PT_FAST_FRAMES - 1.0);
            }
        }
    }

    // --- Накопление: EMA по репроецированной истории ------------------------
    var sum: vec3f;
    var count: f32;
    var sq_sum: vec3f;
    if (history_valid) {
        let hist_avg = prev.rgb / max(prev.w, 1.0);
        sum = hist_avg * keep + cur;
        count = keep + 1.0;
        // Второй момент тем же весом, что и среднее: окно σ совпадает с окном μ.
        let sq_avg = prev_sq.rgb / max(prev.w, 1.0);
        sq_sum = sq_avg * keep + cur * cur;
    } else {
        sum = cur;
        count = 1.0;
        sq_sum = cur * cur;
    }

    // Полный сброс (смена режима/первый кадр) — отключает temporal на кадр.
    if (frame.shadows.z > 0.5) {
        sum = cur;
        count = 1.0;
        sq_sum = cur * cur;
    }

    accum_out[idx] = vec4f(sum, count);
    // .w sq-буфера — счётчик серии нарушений (см. статистический тест).
    sq_out[idx] = vec4f(sq_sum, select(streak, 0.0, frame.shadows.z > 0.5));
    textureStore(pt_display, px, vec4f(sum / count, 1.0));
}
