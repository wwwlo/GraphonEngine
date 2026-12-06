// Шейдинг прокси-попаданий — общий код GI (gi_trace.wgsl) и SSR-фолбэка
// (ssr_fallback.wgsl): ближайшее попадание по прокси-сцене с нормалью и
// материалом (hit_proxies) и физическая подсветка точки попадания —
// emissive + NEE солнца + NEE огней + полусферный ambient
// (proxy_direct_light). Построчный паритет с direct_light патhtrace.wgsl
// (иначе GI расходится с эталоном на одних и тех же поверхностях).
// Вынесено из gi_trace.wgsl планом отражений Этап 3 (2026-11-22): до этого
// SSR-фолбэк дублировал трассировку, но брал для оффскрин-попадания голое
// небо вместо зашейженного объекта.
//
// Подключается:   #import "proxy_shading.wgsl"
// Зависит от proxies.wgsl (буфер сцены, proxy_trace_id, proxy_material,
// proxy_visible) — импортёр обязан подключить и его (include-once).

#import "common.wgsl"
#import "proxies.wgsl"

// Огни — та же uniform-раскладка, что в light.wgsl/pathtrace.wgsl (bgl_frame).
@group(0) @binding(1) var<uniform> point_lights: array<PointLight, 32>;

const PI: f32 = 3.14159265;

struct ProxyHit {
    t: f32,
    n: vec3f,
    albedo: vec3f,
    emissive: vec3f,
    id: u32,
}

// Ближайшее попадание по прокси-сцене (мир); t ≤ 0 — промах. Нормали и
// материалы — те же формулы, что в pathtrace.wgsl. Прозрачные прокси луч
// не трассирует насквозь: стекло подсвечивается как обычная поверхность
// своим direct_light.
fn hit_proxies(ro: vec3f, rd: vec3f) -> ProxyHit {
    return hit_proxies_bounded(ro, rd, 1e30);
}

fn hit_proxies_bounded(ro: vec3f, rd: vec3f, max_distance: f32) -> ProxyHit {
    var hit_id: u32;
    let t = proxy_trace_id_bounded(ro, rd, max_distance, &hit_id);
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
    let base = 1u + num_spheres + (hit_id - num_spheres) * 4u;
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

// Прямая подсветка точки прокси-попадания: emissive + NEE солнца + NEE огней +
// полусферный ambient — построчно то же direct_light, что в pathtrace.wgsl
// (константы ambient — эталон pathtrace.rs, не frame).
fn proxy_direct_light(hit: ProxyHit, surface: vec3f) -> vec3f {
    var result = hit.emissive;

    let n = hit.n;
    let shadow_origin = surface + n * 0.01;

    if (frame.sun_dir.w > 0.0) {
        let l = normalize(frame.sun_dir.xyz);
        let ndotl = max(dot(n, l), 0.0);
        // Back-facing surfaces cannot contribute, so skip the shadow BVH.
        if (ndotl > 0.0 && !proxy_visible(shadow_origin, l, 1e30)) {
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
