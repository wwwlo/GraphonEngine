// Трассировка прокси-сцены (аналитические сферы/OBB + земля) по BVH — общий
// код GI-фолбэка (gi_trace.wgsl), SSR-фолбэка (ssr_fallback.wgsl) и
// path-трассировщика (pathtrace.wgsl).
// Подключается:   #import "proxies.wgsl"
//
// Раскладка буфера (зеркалит build_gi_scene на CPU):
//   [0]                  заголовок (num_spheres, num_boxes, num_nodes, 0)
//   [1 .. 1+ns]          сферы (xyz центр, w радиус)
//   [1+ns .. 1+ns+4nb]   боксы: по 4 vec4 (inv_model, column-major)
//   далее                узлы BVH: интерьер [min, left], [max, right];
//                        лист [min, -1], [max, count], [id0..id3], [пад]
//   [proxies[0].w ..]    материалы: по 3 vec4 на прокси (сначала ns сфер,
//                        потом nb боксов): [albedo.rgb, metal],
//                        [emissive.rgb, transmission], [roughness, ior, 0, 0]
// id прокси < ns → сфера, иначе бокс (id−ns). Плоскость-земля — НЕ implicit:
// процедурная плоскость сцены идёт обычным OBB-прокси (эпсилон-толщина,
// build_gi_scene), сцена без земли трассирует пустоту → небо.
// База секции материалов хранится в заголовке proxies[0].w: узлы BVH
// разного размера (интерьер 2 vec4, лист 4) — из счётчиков её не вывести.
//
// Буфер объявлен здесь на фиксированном слоте group(1) binding(9): WGSL
// запрещает передавать storage-указатели в функции, поэтому импортёры
// обязаны биндить прокси на этот слот (gi_trace, ssr_fallback и pathtrace —
// глядя на bgl_gi_trace / bgl_ssr_fallback / bgl_pt в resources.rs).

// Off by default. Only the diagnostic cs_trace pipeline specializes this value.
// Counters are private per invocation, never atomics shared by the frame.
override PT_AUDIT_PAGE: u32 = 0u;
var<private> pt_audit_work: vec4u; // packed depths, TLAS/proxy pops, BLAS pops, primitive tests
var<private> pt_audit_rays: vec4u; // closest hits, misses, shadow calls, hardware candidates
fn pt_audit_query(depth: u32, distance: f32) {
    if PT_AUDIT_PAGE != 0u {
        // At most four baseline GI samples at each depth, or one camera path.
        pt_audit_work.x += 1u << (4u * depth);
        if distance > 0.0 { pt_audit_rays.x++; } else { pt_audit_rays.y++; }
    }
}

@group(1) @binding(9) var<storage, read> proxies: array<vec4f>;

// Ближайшее попадание луча (МИР) по прокси-BVH; t > 0.01, промах −1.
// В *hit_id пишется id прокси — нормали и материалы считаются снаружи по id.
fn proxy_trace_id_bounded(ro: vec3f, rd: vec3f, max_distance: f32, hit_id: ptr<function, u32>) -> f32 {
    var best_t = -1.0;
    *hit_id = 0u;

    let header = proxies[0];
    let num_spheres = u32(header.x);
    let num_boxes = u32(header.y);
    let num_nodes = u32(header.z);
    let node_base = 1u + num_spheres + num_boxes * 4u;
    if (num_nodes == 0u) {
        return best_t;
    }

    let inv_rd = vec3f(
        select(1.0 / rd.x, 1e30, abs(rd.x) < 1e-9),
        select(1.0 / rd.y, 1e30, abs(rd.y) < 1e-9),
        select(1.0 / rd.z, 1e30, abs(rd.z) < 1e-9),
    );

    var stack: array<u32, 48>;
    var sp = 1u;
    stack[0] = 0u;
    while (sp > 0u) {
        sp -= 1u;
        let n = stack[sp];
        if PT_AUDIT_PAGE == 1u { pt_audit_work.y++; }
        let v0 = proxies[node_base + n * 2u];
        let v1 = proxies[node_base + n * 2u + 1u];

        // Slab-тест узла против текущего best_t.
        var t_min = 0.0;
        var t_max = select(best_t, max_distance, best_t < 0.0);
        var hit_aabb = true;
        for (var a = 0; a < 3; a++) {
            let t0 = (v0[a] - ro[a]) * inv_rd[a];
            let t1 = (v1[a] - ro[a]) * inv_rd[a];
            t_min = max(t_min, min(t0, t1));
            t_max = min(t_max, max(t0, t1));
            if (t_min > t_max) {
                hit_aabb = false;
                break;
            }
        }
        if (!hit_aabb) {
            continue;
        }

        if (v0.w < 0.0) {
            // Лист: сферы/боксы по инлайн-id.
            let count = u32(v1.w);
            let ids = proxies[node_base + n * 2u + 2u];
            for (var k = 0u; k < count; k++) {
                let id = u32(ids[k]);
                if PT_AUDIT_PAGE == 1u { pt_audit_work.w++; }
                if (id < num_spheres) {
                    let sph = proxies[1u + id];
                    let oc = ro - sph.xyz;
                    let b = dot(oc, rd);
                    let c = dot(oc, oc) - sph.w * sph.w;
                    let disc = b * b - c;
                    if (disc < 0.0) {
                        continue;
                    }
                    let t = -b - sqrt(disc);
                    if (t > 0.01 && t <= max_distance && (best_t < 0.0 || t < best_t)) {
                        best_t = t;
                        *hit_id = id;
                    }
                } else {
                    let base = 1u + num_spheres + (id - num_spheres) * 4u;
                    let inv = mat4x4<f32>(
                        proxies[base], proxies[base + 1u],
                        proxies[base + 2u], proxies[base + 3u],
                    );
                    let lo = (inv * vec4f(ro, 1.0)).xyz;
                    let ld = (inv * vec4f(rd, 0.0)).xyz;
                    var b_min = -1e30;
                    var b_max = 1e30;
                    var ok = true;
                    for (var a = 0; a < 3; a++) {
                        let o = lo[a];
                        let d = ld[a];
                        if (abs(d) < 1e-8) {
                            if (abs(o) > 0.5) { ok = false; }
                            continue;
                        }
                        let t0 = (-0.5 - o) / d;
                        let t1 = (0.5 - o) / d;
                        b_min = max(b_min, min(t0, t1));
                        b_max = min(b_max, max(t0, t1));
                    }
                    if (ok && b_max >= max(b_min, 0.01)) {
                        let t = max(b_min, 0.01);
                        if (t <= max_distance && (best_t < 0.0 || t < best_t)) {
                            best_t = t;
                            *hit_id = id;
                        }
                    }
                }
            }
        } else {
            // Интерьер: правый в стек первым — левый обработается раньше.
            stack[sp] = u32(v1.w);
            sp += 1u;
            stack[sp] = u32(v0.w);
            sp += 1u;
        }
    }
    return best_t;
}

// Legacy SSR/PT/debug callers retain their unbounded traversal.
fn proxy_trace_id(ro: vec3f, rd: vec3f, hit_id: ptr<function, u32>) -> f32 {
    return proxy_trace_id_bounded(ro, rd, 1e30, hit_id);
}

// Старая сигнатура (GI/SSR-фолбэки): только дистанция.
fn proxy_trace(ro: vec3f, rd: vec3f) -> f32 {
    var id: u32;
    return proxy_trace_id(ro, rd, &id);
}

// База секции материалов прокси (3 vec4 на прокси, порядок сфер→боксов);
// хранится в заголовке [0].w — см. раскладку выше.
fn proxy_mat_base() -> u32 {
    return u32(proxies[0].w + 0.5);
}

// Материалы прокси id: [albedo.rgb, metal], [emissive.rgb, transmission],
// [roughness, ior, 0, 0].
struct ProxyMat {
    albedo_metal: vec4f,
    emissive: vec4f,
    ext: vec4f,
}

fn proxy_material(id: u32) -> ProxyMat {
    let base = proxy_mat_base() + id * 3u;
    return ProxyMat(proxies[base], proxies[base + 1u], proxies[base + 2u]);
}

// Any-hit для теневых лучей (NEE): true — между 0.01 и t_max есть блокер.
// Тот же обход BVH, но с ранним выходом на первом попадании.
fn proxy_visible(ro: vec3f, rd: vec3f, t_max: f32) -> bool {
    if PT_AUDIT_PAGE == 2u { pt_audit_rays.z++; }
    let header = proxies[0];
    let num_spheres = u32(header.x);
    let num_boxes = u32(header.y);
    let num_nodes = u32(header.z);
    let node_base = 1u + num_spheres + num_boxes * 4u;
    if (num_nodes == 0u) {
        return false;
    }

    let inv_rd = vec3f(
        select(1.0 / rd.x, 1e30, abs(rd.x) < 1e-9),
        select(1.0 / rd.y, 1e30, abs(rd.y) < 1e-9),
        select(1.0 / rd.z, 1e30, abs(rd.z) < 1e-9),
    );

    var stack: array<u32, 48>;
    var sp = 1u;
    stack[0] = 0u;
    while (sp > 0u) {
        sp -= 1u;
        let n = stack[sp];
        if PT_AUDIT_PAGE == 1u { pt_audit_work.y++; }
        let v0 = proxies[node_base + n * 2u];
        let v1 = proxies[node_base + n * 2u + 1u];

        // Slab-тест узла против [0, t_max].
        var t_min = 0.0;
        var t_max_node = t_max;
        var hit_aabb = true;
        for (var a = 0; a < 3; a++) {
            let t0 = (v0[a] - ro[a]) * inv_rd[a];
            let t1 = (v1[a] - ro[a]) * inv_rd[a];
            t_min = max(t_min, min(t0, t1));
            t_max_node = min(t_max_node, max(t0, t1));
            if (t_min > t_max_node) {
                hit_aabb = false;
                break;
            }
        }
        if (!hit_aabb) {
            continue;
        }

        if (v0.w < 0.0) {
            // Лист: сферы/боксы по инлайн-id.
            let count = u32(v1.w);
            let ids = proxies[node_base + n * 2u + 2u];
            for (var k = 0u; k < count; k++) {
                let id = u32(ids[k]);
                if PT_AUDIT_PAGE == 1u { pt_audit_work.w++; }
                if (id < num_spheres) {
                    let sph = proxies[1u + id];
                    let oc = ro - sph.xyz;
                    let b = dot(oc, rd);
                    let c = dot(oc, oc) - sph.w * sph.w;
                    let disc = b * b - c;
                    if (disc < 0.0) {
                        continue;
                    }
                    let t = -b - sqrt(disc);
                    if (t > 0.01 && t < t_max) {
                        return true;
                    }
                } else {
                    let base = 1u + num_spheres + (id - num_spheres) * 4u;
                    let inv = mat4x4<f32>(
                        proxies[base], proxies[base + 1u],
                        proxies[base + 2u], proxies[base + 3u],
                    );
                    let lo = (inv * vec4f(ro, 1.0)).xyz;
                    let ld = (inv * vec4f(rd, 0.0)).xyz;
                    var b_min = -1e30;
                    var b_max = 1e30;
                    var ok = true;
                    for (var a = 0; a < 3; a++) {
                        let o = lo[a];
                        let d = ld[a];
                        if (abs(d) < 1e-8) {
                            if (abs(o) > 0.5) { ok = false; }
                            continue;
                        }
                        let t0 = (-0.5 - o) / d;
                        let t1 = (0.5 - o) / d;
                        b_min = max(b_min, min(t0, t1));
                        b_max = min(b_max, max(t0, t1));
                    }
                    if (ok && b_max >= max(b_min, 0.01) && b_min < t_max) {
                        return true;
                    }
                }
            }
        } else {
            // Интерьер: правый в стек первым — левый обработается раньше.
            stack[sp] = u32(v1.w);
            sp += 1u;
            stack[sp] = u32(v0.w);
            sp += 1u;
        }
    }
    return false;
}
