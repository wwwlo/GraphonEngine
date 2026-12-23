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
//                        лист [min, -1], [max, count], [id0..id3], [median ranks or pad]
//   An opt-in left link carries the split axis in a fractional quarter.
//   Threaded mode instead stores the subtree escape index in this slot.
//   The implicit left child is node+1, the node count is the stop sentinel.
//   Node size, right link and the section offsets never change.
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

// Off by default. Only the opt-in WebRay/SSRTGI diagnostic pipelines specialize it.
// Counters are private per invocation, never atomics shared by the frame.
const PROXY_NEAR_FIRST: bool = false;
const PROXY_MEDIAN_RANKS: bool = false;
const PROXY_THREADED: bool = false;
const PROXY_VECTOR_BOX: bool = false;
override PT_AUDIT_PAGE: u32 = 0u;
var<private> pt_audit_work: vec4u; // packed depths, TLAS/proxy pops, BLAS pops, primitive tests
var<private> pt_audit_rays: vec4u; // closest hits, misses, shadow calls, hardware candidates
var<private> pt_audit_proxy: vec4u; // closest nodes/tests, shadow nodes/tests
fn pt_audit_query(depth: u32, distance: f32) {
    if PT_AUDIT_PAGE != 0u {
        // At most four baseline GI samples at each depth, or one camera path.
        pt_audit_work.x += 1u << (4u * depth);
        if distance > 0.0 { pt_audit_rays.x++; } else { pt_audit_rays.y++; }
    }
}

#import "terrain_query.wgsl"
#import "proxy_trace_policy.wgsl"

// Extended box slot: an affine inverse has column[0].w == 0. A terrain slot
// instead stores [bounds.min,-1], [bounds.max,absolute tile header], padding.
// AABB is broad phase only. The optional payload ends at the original material table.
fn proxy_terrain_tile(slot:u32)->u32 {
    if GE_TERRAIN_PROGRAM && proxies[slot].w == -1.0 { return u32(proxies[slot+1u].w); }
    return 0u;
}
fn proxy_terrain_bounds_overlap(slot:u32,p:vec3f,r:f32)->bool {
    return all(p+vec3f(r)>=proxies[slot].xyz) && all(p-vec3f(r)<=proxies[slot+1u].xyz);
}
fn proxy_has_terrain(h:vec4f)->bool {
    return GE_TERRAIN_PROGRAM && u32(h.w)>1u+u32(h.x)+4u*u32(h.y)+2u*u32(h.z);
}

// Use PBRT's split-axis sign ordering. This never tests a child AABB
// prematurely and leaves the existing slab test and stack capacity intact.
fn proxy_children(left_link: f32, right_link: f32, rd: vec3f) -> vec2u {
    let children = vec2u(u32(left_link), u32(right_link));
    if PROXY_NEAR_FIRST {
        let hint = u32(fract(left_link) * 4.0);
        if hint != 0u && rd[hint - 1u] < 0.0 {
            return children.yx;
        }
    }
    return children;
}

// Opt-in OBB interval with the unchanged scalar division and parallel-axis
// semantics. Keep parallel slabs unconstrained only if the origin is in them.
fn proxy_box_interval(lo: vec3f, ld: vec3f) -> vec2f {
    let parallel = select(abs(ld) < vec3f(1e-8), ld == vec3f(0.0), GE_HYBRID_RAY);
    if any(select(vec3<bool>(false), abs(lo) > vec3f(0.5), parallel)) {
        return vec2f(1e30, -1e30);
    }
    let d = select(ld, vec3f(1.0), parallel);
    let t0 = (vec3f(-0.5) - lo) / d;
    let t1 = (vec3f(0.5) - lo) / d;
    let a = select(min(t0, t1), vec3f(-1e30), parallel);
    let b = select(max(t0, t1), vec3f(1e30), parallel);
    return vec2f(max(-1e30, max(a.x, max(a.y, a.z))),
                 min(1e30, min(b.x, min(b.y, b.z))));
}

// Use this accessor for ABI readers that do not use the shared walk.
fn proxy_left_child(node: u32, link: f32) -> u32 {
    return select(u32(link), node + 1u, PROXY_THREADED);
}

fn proxy_precedes(node_base: u32, order: u32, best_order: u32) -> bool {
    if PROXY_MEDIAN_RANKS {
        let a = proxies[node_base + (order >> 2u) * 2u + 3u][order & 3u];
        let b = proxies[node_base + (best_order >> 2u) * 2u + 3u][best_order & 3u];
        return a < b;
    }
    // Packed median nodes are in the original left-first DFS order.
    return order < best_order;
}

fn proxy_closer(node_base: u32, t: f32, best_t: f32, order: u32, best_order: u32) -> bool {
    return best_t < 0.0 || t < best_t
        || ((PROXY_NEAR_FIRST || PROXY_MEDIAN_RANKS) && t == best_t
            && proxy_precedes(node_base, order, best_order));
}

// Ближайшее попадание луча (МИР) по прокси-BVH; t > 0.01, промах −1.
// В *hit_id пишется id прокси — нормали и материалы считаются снаружи по id.
// Use exactly the same analytical roots for a Hybrid closest query and a
// separate light visibility query. The upper endpoint is chosen by the caller.
fn proxy_sphere_candidate(sph:vec4f,ro:vec3f,rd:vec3f,ray_min:f32)->f32 {
    let oc=ro-sph.xyz;
    let b=dot(oc,rd);
    if GE_HYBRID_RAY {
        let dd=dot(rd,rd);
        let c=cross(oc,rd);
        let disc=dd*sph.w*sph.w-dot(c,c);
        if disc<0. {return -1.;}
        let root=sqrt(disc);
        let enter=(-b-root)/dd;
        return select((-b+root)/dd,enter,enter>ray_min);
    }
    let disc=b*b-(dot(oc,oc)-sph.w*sph.w);
    if disc<0. {return -1.;}
    return -b-sqrt(disc);
}

fn proxy_walk_closest(ro: vec3f, rd: vec3f, ray_min:f32, max_distance: f32, hit_id: ptr<function, u32>, hit_face:ptr<function,u32>) -> f32 {
    if PT_AUDIT_PAGE == 11u { pt_audit_rays.w++; } // actual primary BVH walks, not shadow rays
    var best_t = -1.0;
    var best_order = 0u;
    *hit_id = 0u;
    *hit_face = 0xffffffffu;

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
    var next_node = 0u;
    if !PROXY_THREADED { stack[0] = 0u; }
    loop {
        var n = next_node;
        if PROXY_THREADED {
            if n >= num_nodes { break; }
        } else {
            if sp == 0u { break; }
            sp -= 1u;
            n = stack[sp];
        }
        if PT_AUDIT_PAGE == 1u { pt_audit_work.y++; }
        let v0 = proxies[node_base + n * 2u];
        let v1 = proxies[node_base + n * 2u + 1u];
        let leaf = v0.w < 0.0;
        if PROXY_THREADED {
            // Advance past the subtree on a miss, or past a fixed-size leaf.
            next_node = u32(select(v0.w, f32(n + 2u), leaf));
        }

        if PT_AUDIT_PAGE == 3u { pt_audit_proxy.x++; }

        // Slab-тест узла против текущего best_t.
        var t_min = select(0.,ray_min,GE_HYBRID_RAY);
        var t_max = select(best_t, max_distance, best_t < 0.0);
        var hit_aabb = true;
        for (var a = 0; a < 3; a++) {
            if GE_HYBRID_RAY && rd[a]==0. {
                if ro[a]<v0[a] || ro[a]>v1[a] { hit_aabb=false;break; }
                continue;
            }
            var t0 = (v0[a] - ro[a]) * inv_rd[a];
            var t1 = (v1[a] - ro[a]) * inv_rd[a];
            if GE_HYBRID_RAY {t0=(v0[a]-ro[a])/rd[a];t1=(v1[a]-ro[a])/rd[a];}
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

        if leaf {
            // Лист: сферы/боксы по инлайн-id.
            let count = u32(v1.w);
            let ids = proxies[node_base + n * 2u + 2u];
            for (var k = 0u; k < count; k++) {
                let id = u32(ids[k]);
                if PT_AUDIT_PAGE == 1u { pt_audit_work.w++; }
                if PT_AUDIT_PAGE == 3u { pt_audit_proxy.y++; }
                let order = (n << 2u) | k;
                if (id < num_spheres) {
                    let sph = proxies[1u + id];
                    let t = proxy_sphere_candidate(sph,ro,rd,ray_min);
                    if (t > ray_min && t <= max_distance && proxy_closer(node_base, t, best_t, order, best_order)) {
                        best_t = t;
                        best_order = order;
                        *hit_id = id; *hit_face=0xffffffffu;
                    }
                } else {
                    let base = 1u + num_spheres + (id - num_spheres) * 4u;
                    let tile = proxy_terrain_tile(base);
                    if tile != 0u {
                        let candidate = trace_tile_candidate(tile,ro,rd,ray_min,select(max_distance,best_t,best_t>=0.0));
                        let t=candidate.t;
                        if t>0.0 && proxy_closer(node_base,t,best_t,order,best_order) {
                            best_t=t; best_order=order; *hit_id=id; *hit_face=candidate.face;
                        }
                        continue;
                    }
                    let inv = mat4x4<f32>(
                        proxies[base], proxies[base + 1u],
                        proxies[base + 2u], proxies[base + 3u],
                    );
                    let lo = (inv * vec4f(ro, 1.0)).xyz;
                    let ld = (inv * vec4f(rd, 0.0)).xyz;
                    var b_min = -1e30;
                    var b_max = 1e30;
                    var ok = true;
                    if PROXY_VECTOR_BOX && !GE_HYBRID_RAY {
                        let interval = proxy_box_interval(lo, ld);
                        b_min = interval.x;
                        b_max = interval.y;
                    } else {
                        for (var a = 0; a < 3; a++) {
                            let o = lo[a];
                            let d = ld[a];
                            if (select(abs(d) < 1e-8,d==0.,GE_HYBRID_RAY)) {
                                if (abs(o) > 0.5) { ok = false; }
                                continue;
                            }
                            let t0 = (-0.5 - o) / d;
                            let t1 = (0.5 - o) / d;
                            b_min = max(b_min, min(t0, t1));
                            b_max = min(b_max, max(t0, t1));
                        }
                    }
                    if (ok && b_max >= max(b_min, ray_min)) {
                        var t = max(b_min, ray_min);
                        if GE_HYBRID_RAY {
                            t=select(b_max,b_min,b_min>ray_min);if t<=ray_min {continue;}
                        }
                        if (t <= max_distance && proxy_closer(node_base, t, best_t, order, best_order)) {
                            best_t = t;
                            best_order = order;
                            *hit_id = id; *hit_face=0xffffffffu;
                        }
                    }
                }
            }
        } else if PROXY_THREADED {
            next_node = proxy_left_child(n, v0.w);
        } else {
            let children = proxy_children(v0.w, v1.w, rd);
            stack[sp] = children.y;
            sp += 1u;
            stack[sp] = children.x;
            sp += 1u;
        }
    }
    return best_t;
}

// Legacy SSR/PT/debug callers retain their unbounded traversal.
fn proxy_trace_id_bounded(ro:vec3f,rd:vec3f,max_distance:f32,hit_id:ptr<function,u32>)->f32 {
    var face:u32;
    return proxy_walk_closest(ro,rd,0.01,max_distance,hit_id,&face);
}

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
    if PT_AUDIT_PAGE == 2u || PT_AUDIT_PAGE == 4u || PT_AUDIT_PAGE == 12u { pt_audit_rays.z++; }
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
    var next_node = 0u;
    if !PROXY_THREADED { stack[0] = 0u; }
    loop {
        var n = next_node;
        if PROXY_THREADED {
            if n >= num_nodes { break; }
        } else {
            if sp == 0u { break; }
            sp -= 1u;
            n = stack[sp];
        }
        if PT_AUDIT_PAGE == 1u { pt_audit_work.y++; }
        let v0 = proxies[node_base + n * 2u];
        let v1 = proxies[node_base + n * 2u + 1u];
        let leaf = v0.w < 0.0;
        if PROXY_THREADED {
            // Advance past the subtree on a miss, or past a fixed-size leaf.
            next_node = u32(select(v0.w, f32(n + 2u), leaf));
        }

        if PT_AUDIT_PAGE == 3u || PT_AUDIT_PAGE == 5u { pt_audit_proxy.z++; }

        // Slab-тест узла против [0, t_max].
        var t_min = 0.0;
        var t_max_node = t_max;
        var hit_aabb = true;
        for (var a = 0; a < 3; a++) {
            if GE_HYBRID_RAY && rd[a]==0. {
                if ro[a]<v0[a] || ro[a]>v1[a] { hit_aabb=false;break; }
                continue;
            }
            var t0=(v0[a]-ro[a])*inv_rd[a];
            var t1=(v1[a]-ro[a])*inv_rd[a];
            if GE_HYBRID_RAY { t0=(v0[a]-ro[a])/rd[a];t1=(v1[a]-ro[a])/rd[a]; }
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

        if leaf {
            // Лист: сферы/боксы по инлайн-id.
            let count = u32(v1.w);
            let ids = proxies[node_base + n * 2u + 2u];
            for (var k = 0u; k < count; k++) {
                let id = u32(ids[k]);
                if PT_AUDIT_PAGE == 1u { pt_audit_work.w++; }
                if PT_AUDIT_PAGE == 3u || PT_AUDIT_PAGE == 5u { pt_audit_proxy.w++; }
                if (id < num_spheres) {
                    let sph = proxies[1u + id];
                    let t = proxy_sphere_candidate(sph,ro,rd,0.01);
                    if (t > 0.01 && t < t_max) {
                        return true;
                    }
                } else {
                    let base = 1u + num_spheres + (id - num_spheres) * 4u;
                    let tile = proxy_terrain_tile(base);
                    if tile != 0u {
                        // Match the open light endpoint of the legacy shadow test.
                        if t_max>0.01 && trace_shadow_tile(tile,ro,rd,0.01,bitcast<f32>(bitcast<u32>(t_max)-1u)) {return true;}
                        continue;
                    }
                    let inv = mat4x4<f32>(
                        proxies[base], proxies[base + 1u],
                        proxies[base + 2u], proxies[base + 3u],
                    );
                    let lo = (inv * vec4f(ro, 1.0)).xyz;
                    let ld = (inv * vec4f(rd, 0.0)).xyz;
                    var b_min = -1e30;
                    var b_max = 1e30;
                    var ok = true;
                    if PROXY_VECTOR_BOX && !GE_HYBRID_RAY {
                        let interval = proxy_box_interval(lo, ld);
                        b_min = interval.x;
                        b_max = interval.y;
                    } else {
                        for (var a = 0; a < 3; a++) {
                            let o = lo[a];
                            let d = ld[a];
                            if (select(abs(d) < 1e-8,d==0.,GE_HYBRID_RAY)) {
                                if (abs(o) > 0.5) { ok = false; }
                                continue;
                            }
                            let t0 = (-0.5 - o) / d;
                            let t1 = (0.5 - o) / d;
                            b_min = max(b_min, min(t0, t1));
                            b_max = min(b_max, max(t0, t1));
                        }
                    }
                    if GE_HYBRID_RAY {
                        let t=select(b_max,b_min,b_min>0.01);
                        if ok && b_max>=b_min && t>0.01 && t<t_max {return true;}
                    } else if (ok && b_max >= max(b_min, 0.01) && b_min < t_max) {
                        return true;
                    }
                }
            }
        } else if PROXY_THREADED {
            next_node = proxy_left_child(n, v0.w);
        } else {
            // Keep any-hit order fixed when benchmarking closest-hit ordering.
            stack[sp] = u32(v1.w);
            sp += 1u;
            stack[sp] = u32(v0.w);
            sp += 1u;
        }
    }
    return false;
}
