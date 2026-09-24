// Path-трассировщик в стиле webray (github.com/BLaZeKiLL/webray, MIT):
// compute-кернел с прогрессивным накоплением сэмплов по кадрам — 1 сэмпл
// на пиксель за диспетч, сходимость при неподвижной камере, сброс при
// движении. RNG — PCG32 из webray.
//
// Светопередача — точное зеркало CPU-эталона crates/graphon_app/src/bin/
// pathtrace.rs (фаза 4): NEE-теневые лучи к солнцу и точечным огням,
// emissive, металл-зеркало, косинус-бонсы, полусферный ambient, шахматный
// пол, небо common.wgsl. Диэлектрик/преломления webray не переносились —
// в движке нет прозрачной геометрии. Анимированные объекты (прыгающий
// куб, пульс огней) не сбрасывают накопление — на сойдшемся кадре они
// выглядят полупрозрачным «призраком» по траектории (сознательный компромисс).
//
// Режим DebugView::PathTrace: результат копозита — sum/count в pt_display
// (HDR), тонмаппинг делает composite.wgsl (mode 14) — тем же ACES, что и
// финал, для прямого сравнения с финальным кадром и reference.png.

#import "common.wgsl"
#import "proxies.wgsl"

// Огни — та же uniform-раскладка, что в light.wgsl (group 0, bgl_frame_compute).
@group(0) @binding(1) var<uniform> point_lights: array<PointLight, 32>;

// Накопитель: rgb = сумма радиансей, a = счётчик сэмплов (пиксель = 1 слот).
@group(1) @binding(0) var<storage, read_write> accum: array<vec4f>;
// HDR-среднее для композита (тонмаппится в composite.wgsl, mode 14/15)
// и аддитивного применения непрямого света (indirect_apply.wgsl).
@group(1) @binding(2) var pt_display: texture_storage_2d<rgba16float, write>;

// GBuffer-приёмник для ветки непрямого освещения (mode ≠ PathTrace):
// позиция из глубины, нормаль и albedo видимой поверхности.
@group(1) @binding(3) var g_depth: texture_depth_2d;
@group(1) @binding(4) var g_albedo_ao: texture_2d<f32>;
@group(1) @binding(5) var g_normal_rough: texture_2d<f32>;

const PT_WORKGROUP: u32 = 8u;
// Как в pathtrace.rs: первичный луч + 2 бонса.
const MAX_BOUNCES: u32 = 2u;
const PI: f32 = 3.14159265;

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

// === Сцена ==================================================================

struct PtHit {
    t: f32,
    n: vec3f,
    albedo: vec3f,
    emissive: vec3f,
    metal: f32,
}

// Шахматка земли 1.5 (как mesh.wgsl и pathtrace.rs).
fn plane_albedo(pos: vec3f) -> vec3f {
    let c = floor(pos.x * 1.5) + floor(pos.z * 1.5);
    let k = select(0.32, 0.85, fract(c * 0.5) < 0.5);
    return vec3f(k);
}

// Ближайшее попадание по прокси-сцене; земля — плоскость y=0.
fn hit_scene(ro: vec3f, rd: vec3f) -> PtHit {
    var hit_id: u32;
    let t = proxy_trace_id(ro, rd, &hit_id);
    if (t < 0.0) {
        return PtHit(-1.0, vec3f(0.0), vec3f(0.0), vec3f(0.0), 0.0);
    }
    let p = ro + rd * t;
    if (hit_id == PROXY_PLANE_ID) {
        return PtHit(t, vec3f(0.0, 1.0, 0.0), plane_albedo(p), vec3f(0.0), 0.0);
    }

    let header = proxies[0];
    let num_spheres = u32(header.x);
    let mat = proxy_material(hit_id);
    if (hit_id < num_spheres) {
        let sph = proxies[1u + hit_id];
        let n = (p - sph.xyz) / sph.w;
        return PtHit(t, n, mat.albedo_metal.rgb, mat.emissive.rgb, mat.albedo_metal.w);
    }

    // OBB: нормаль — локальная ось входа; на поверхности бокса одна
    // координата локальной точки ≈ ±0.5 — доминанта надёжна.
    let num_boxes = u32(header.y);
    let base = 1u + num_spheres + hit_id * 4u;
    let inv = mat4x4<f32>(proxies[base], proxies[base + 1u], proxies[base + 2u], proxies[base + 3u]);
    let lp = (inv * vec4f(p, 1.0)).xyz;
    // Ось с максимальной |координатой| локальной точки.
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
    let n = normalize((transpose(inv) * vec4f(nl, 0.0)).xyz);
    return PtHit(t, n, mat.albedo_metal.rgb, mat.emissive.rgb, mat.albedo_metal.w);
}

// === Интегратор (зеркало pathtrace.rs) ======================================

// Прямая подсветка точки попадания: emissive + NEE солнца + NEE огней +
// полусферный ambient. Общая для полного трассировщика и ветки непрямого
// света; surface — точка попадания.
fn direct_light(hit: PtHit, surface: vec3f) -> vec3f {
    var result = hit.emissive;

    let n = hit.n;
    let shadow_origin = surface + n * 0.01;

    // Солнце: NEE с теневым лучом.
    // !proxy_visible: true = блокер на пути (не путать с CPU visible()).
    if (frame.sun_dir.w > 0.0) {
        let l = normalize(frame.sun_dir.xyz);
        if (!proxy_visible(shadow_origin, l, 1e30)) {
            let ndotl = max(dot(n, l), 0.0);
            result += (hit.albedo / PI) * frame.sun_color.rgb * frame.sun_dir.w * ndotl;
        }
    }

    // Точечные огни: NEE, квадратичное затухание (как light.wgsl).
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
        result += (hit.albedo / PI) * ndotl * pl.color.rgb * point_light_falloff(dist, r);
    }

    // Полусферный ambient — константы эталона pathtrace.rs (не frame:
    // эталон «без SSAO» фиксирует свои числа; зеркало world.rs ambient).
    let hemi = mix(
        vec3f(0.32, 0.26, 0.20) * 0.08,
        vec3f(0.34, 0.46, 0.66) * 0.12,
        n.y * 0.5 + 0.5,
    );
    result += hemi * hit.albedo;
    return result;
}

fn trace_path(ro0: vec3f, rd0: vec3f, state: ptr<function, u32>) -> vec3f {
    var ro = ro0;
    var rd = rd0;
    var throughput = vec3f(1.0);
    var radiance = vec3f(0.0);

    for (var bounce = 0u; bounce <= MAX_BOUNCES; bounce++) {
        let hit = hit_scene(ro, rd);
        if (hit.t < 0.0) {
            // Промах — небо; диск и гало солнца ×0.2 (как в pathtrace.rs).
            radiance += throughput * sky_radiance(rd, frame.sun_dir.w * 0.2);
            break;
        }

        let surface = ro + rd * hit.t;
        radiance += throughput * direct_light(hit, surface);

        // Бонс: металл — зеркало, диффуз — косинус (cosθ/π · PDF cosθ/π = 1).
        throughput *= hit.albedo;
        rd = select(cosine_hemisphere(hit.n, state), normalize(reflect(rd, hit.n)), hit.metal > 0.5);
        ro = surface + hit.n * 0.01;
        if (max(throughput.x, max(throughput.y, throughput.z)) < 0.01) {
            break;
        }
    }
    return radiance;
}

// Непрямое освещение (webray-style MC, отдельно от SSRTGI): один
// косинус-бонс от видимой поверхности; точка удара — прямая подсветка
// (direct_light), промах — небо (часть небесного света приходит косвенно).
// Результат = albedo × радианс (cosθ/π · PDF cosθ/π = 1). 1 сэмпл/кадр,
// накопление — в cs_main.
fn indirect_term(pos: vec3f, n: vec3f, albedo: vec3f, state: ptr<function, u32>) -> vec3f {
    let dir = cosine_hemisphere(n, state);
    let hit = hit_scene(pos + n * 0.01, dir);
    if (hit.t < 0.0) {
        return albedo * sky_radiance(dir, frame.sun_dir.w * 0.2);
    }
    return albedo * direct_light(hit, pos + dir * hit.t);
}

@compute @workgroup_size(PT_WORKGROUP, PT_WORKGROUP)
fn cs_main(@builtin(global_invocation_id) gid: vec3u) {
    let dims = vec2u(textureDimensions(pt_display));
    if (gid.x >= dims.x || gid.y >= dims.y) {
        return;
    }
    let px = vec2u(gid.xy);

    // Сид PCG32: пиксель + кадр (каждый кадр — новый квази-МК сэмпл).
    var rng: u32 = (px.x * 1973u + px.y * 9277u + u32(frame.shadows.y + 0.5) * 26699u) | 1u;

    // Ветка по режиму: 14 (PathTrace) — полный трассировщик от камеры;
    // остальные режимы — непрямое освещение от видимой поверхности
    // (аддитивно в LightBuffer через indirect_apply.wgsl).
    var radiance: vec3f;
    if (u32(frame.params.y + 0.5) == 14u) {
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
            radiance = vec3f(0.0); // небо — непрямого вклада нет
        } else {
            // Центр текселя (без джиттера — точка приёмника стабильна по кадрам).
            let uv = (vec2f(px) + vec2f(0.5)) / vec2f(dims);
            let world = world_pos(uv, depth);
            let g0 = textureLoad(g_albedo_ao, vec2i(px), 0);
            let g1 = textureLoad(g_normal_rough, vec2i(px), 0);
            let n = oct_normal_world(g1.xy);
            radiance = indirect_term(world, n, g0.rgb, &rng);
        }
    }
    if (any(radiance != radiance)) {
        radiance = vec3f(0.0); // NaN-защита накопителя
    }

    // Накопление: reset игнорирует прошлую историю без очистки буфера.
    let reset = frame.shadows.z > 0.5;
    let idx = px.y * dims.x + px.x;
    let prev = accum[idx];
    let count = select(u32(prev.w + 0.5) + 1u, 1u, reset);
    let sum = select(prev.rgb + radiance, radiance, reset);
    accum[idx] = vec4f(sum, f32(count));
    textureStore(pt_display, vec2i(px), vec4f(sum / f32(count), 1.0));
}
