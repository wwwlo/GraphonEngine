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
//                        лист [min, -1], [max, count], [id0..id3], [median ranks, segment certificates, or pad]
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
const PROXY_SEGMENT_MASKS: bool = false;
const PROXY_SEGMENT_GROUPS: bool = false;
override PT_AUDIT_PAGE: u32 = 0u;
var<private> pt_audit_work: vec4u; // packed depths, TLAS/proxy pops, BLAS pops, primitive tests
var<private> pt_audit_rays: vec4u; // closest hits, misses, shadow calls, hardware candidates
var<private> pt_audit_proxy: vec4u; // closest nodes/tests, shadow nodes/tests
// Separate group diagnostics; never write atomics or enable counters in timed pipelines.
var<private> pt_audit_proxy_groups:vec4u; // group decodes, cache hits, certified sphere skips, descriptor-confirmed skips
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

// Finite query envelope in world space. Keep the original origin and far end
// rather than reconstructed leaf entry/exit values; both query types retain
// their original exact open/closed endpoint tests. Long/infinite light rays,
// non-unit directions and legacy numerical semantics never use certificates.
struct ProxySegment { lo:vec3f, hi:vec3f, enabled:bool }
fn proxy_segment(ro:vec3f, rd:vec3f, far:f32)->ProxySegment {
    var seg:ProxySegment;
    if PROXY_SEGMENT_GROUPS {
        let o=bitcast<vec4u>(vec4f(ro,far))&vec4u(0x7fffffffu);
        let d=bitcast<vec3u>(rd)&vec3u(0x7fffffffu);
        if any(o>=vec4u(0x7f800000u)) || any(d>=vec3u(0x7f800000u)) {return seg;}
    }
    if (PROXY_SEGMENT_MASKS || PROXY_SEGMENT_GROUPS) && GE_HYBRID_RAY && !PROXY_MEDIAN_RANKS &&
        far>0.0 && far<1e15 && all(abs(ro)<vec3f(1e15)) && abs(dot(rd,rd)-1.0)<=0.0002 {
        let travel=rd*far;
        let end=ro+travel;
        let pad=(vec3f(1.0)+abs(ro)+abs(travel))*0.000004;
        seg.lo=min(ro,end)-pad;
        seg.hi=max(ro,end)+pad;
        seg.enabled=true;
    }
    return seg;
}

// One bit per ID lane. Decode numeric certificates only after sanitizing
// them (never cast a NaN); malformed nibble order invalidates that lane.
fn proxy_segment_candidates(seg:ProxySegment, node:u32, a:vec3f, b:vec3f, count:u32)->u32 {
    if !PROXY_SEGMENT_MASKS || !GE_HYBRID_RAY || !seg.enabled || count<2u {return 15u;}
    if !all(a<=b) || !all(max(abs(a),abs(b))<vec3f(1e15)) {return 15u;}
    let words=proxies[node+3u];
    let valid=(words<=vec4f(-1.0)) & (words>=vec4f(-16777216.0)) & (floor(words)==words);
    if !any(valid) {return 15u;}
    let codes=vec4u(select(vec4f(0.0),-words-vec4f(1.0),valid));
    var sane=valid;
    var reject=vec4<bool>(false);
    for (var k=0u; k<3u; k++) {
        let pair=codes >> vec4u(8u*k);
        let qlo=pair & vec4u(15u);
        let qhi=(pair >> vec4u(4u)) & vec4u(15u);
        sane=sane & (qlo<=qhi);
        let width=(b[k]-a[k])/15.0;
        let pad=0.000004*(1.0+abs(a[k])+abs(b[k]));
        let lower=vec4f(a[k]-pad)+vec4f(qlo)*width;
        let upper=vec4f(a[k]+pad)+vec4f(qhi)*width;
        reject=reject | (vec4f(seg.hi[k])<lower) | (vec4f(seg.lo[k])>upper);
    }
    let keep=select(vec4u(1u,2u,4u,8u),vec4u(0u),sane & reject);
    return keep.x | keep.y | keep.z | keep.w;
}

// Numeric tails live after the ordinary median BVH nodes (no extra binding).
// A cache is owned by ONE ray, not an invocation: the closest and shadow
// queries of a bounce never reuse each other's segment or candidate bits.
struct ProxyGroupCache {
    pair_plus_one:u32, root:u32, end:u32, count:u32,
    members:vec4u, bits:u32, sphere_trust:u32,
}
fn proxy_group_uint4(v:vec4f, limit:f32)->bool {
    // All actual metadata are nonnegative numeric-f32 integers. Check their
    // bits before arithmetic: GPU fast-math floating comparisons can assume
    // non-NaN operands (and FTZ treats a denormal as 0).
    let bits=bitcast<vec4u>(v);
    if !all(bits<=vec4u(bitcast<u32>(limit))) {return false;}
    return all(bits==bitcast<vec4u>(floor(v)));
}
fn proxy_group_halfwords(lo:f32, hi:f32)->u32 {
    return u32(lo) | (u32(hi)<<16u);
}
fn proxy_group_bin(x:f32, a:f32, b:f32)->u32 {
    // Clamp the numerator before division: even a very short bin interval
    // and a long segment cannot overflow when converting the result to u32.
    let f=(clamp(x,a,b)-a)/(b-a);
    return min(u32(f*8.0),7u);
}
fn proxy_group_decode(seg:ProxySegment, ro:vec3f, base:u32, pair:u32)->ProxyGroupCache {
    var empty:ProxyGroupCache;
    let table=base+2u*pair;
    let a=proxies[table];
    let b=proxies[table+1u];
    let footer=proxies[table+26u];
    let membership=proxies[table+27u];
    let a_bits=bitcast<vec4u>(a);
    let b_bits=bitcast<vec4u>(b);
    let footer_bits=bitcast<vec4u>(footer);
    let trusted=a_bits.w==bitcast<u32>(70221.0);
    let world_limit=vec3u(bitcast<u32>(1e15));
    // The integer magnitude comparisons also reject both signs of NaN/Inf,
    // before min/max or comparison can discard their payloads.
    if (!trusted && a_bits.w!=bitcast<u32>(70220.0)) ||
        !all((a_bits.xyz&vec3u(0x7fffffffu))<world_limit) ||
        !all((b_bits.xyz&vec3u(0x7fffffffu))<world_limit) ||
        !all(a.xyz<=b.xyz) ||
        !proxy_group_uint4(vec4f(b.w,0.0,0.0,0.0),32.0) ||
        b_bits.w==0u || footer_bits.w!=bitcast<u32>(70222.0) ||
        footer_bits.z!=b_bits.w ||
        !proxy_group_uint4(footer,16777216.0) ||
        !(footer.x<footer.y && footer.y<=f32(pair)) ||
        !proxy_group_uint4(membership,16777215.0) {return empty;}
    var group:ProxyGroupCache;
    group.pair_plus_one=pair+1u;
    group.root=u32(footer.x);
    group.end=u32(footer.y);
    group.count=u32(b.w);
    group.members=vec4u(membership);
    group.bits=0xffffffffu;
    group.sphere_trust=select(0u,16u,trusted);
    let extent=b.xyz-a.xyz;
    let scale=max(abs(a.xyz),abs(b.xyz));
    let coord_pad=(vec3f(1.0)+scale)*0.000008;
    var pad=coord_pad;
    if trusted {
        // Canonical packed sphere bounds enclose every center. The largest
        // group extent plus coordinate-roundoff bounds every member radius,
        // even for sub-ulp radii at a large world-space translation. Thus
        // this per-ray guard dominates proxy_segment_sphere_outside for all
        // encoded sphere lanes. Non-spheres still confirm in local space.
        let oc=max(abs(ro-a.xyz),abs(ro-b.xyz));
        let span=extent+coord_pad;
        let radius=max(span.x,max(span.y,span.z));
        let guard=(1.0+max(oc.x,max(oc.y,oc.z))+radius)*0.0078125;
        pad+=vec3f(guard)+(vec3f(guard)+abs(seg.lo)+abs(seg.hi))*0.000004;
    }
    let lower=seg.lo-pad;
    let upper=seg.hi+pad;
    if any(upper<a.xyz) || any(lower>b.xyz) {group.bits=0u; return group;}
    for(var axis=0u;axis<3u;axis++) {
        // A collapsed (including subnormal) or fully covered axis cannot
        // remove any candidate. The envelope is padded on both sides.
        if extent[axis]<1e-30 || (lower[axis]<=a[axis] && upper[axis]>=b[axis]) {continue;}
        let bin0=proxy_group_bin(lower[axis],a[axis],b[axis]);
        let bin1=proxy_group_bin(upper[axis],a[axis],b[axis]);
        let first=table+2u+axis*8u;
        let starts=proxies[first+bin1].xy;
        let ends=proxies[first+bin0].zw;
        if !proxy_group_uint4(vec4f(starts,ends),65535.0) {return empty;}
        group.bits &= proxy_group_halfwords(starts.x,starts.y) & proxy_group_halfwords(ends.x,ends.y);
    }
    return group;
}

// Return leaf-local bits 0..3, plus bit 4 only for producer-certified spheres.
// Missing/foreign tables, cross-leaf references and mixed ABI inputs fail open.
fn proxy_leaf_mask(seg:ProxySegment, ro:vec3f, base:u32, nodes:u32, n:u32,
                   a:vec3f, b:vec3f, count:u32, cache:ptr<function,ProxyGroupCache>)->u32 {
    if !PROXY_SEGMENT_GROUPS {return proxy_segment_candidates(seg,base+2u*n,a,b,count);}
    if !GE_HYBRID_RAY || PROXY_MEDIAN_RANKS || PROXY_THREADED ||
        !seg.enabled || count==0u || count>4u {return 15u;}
    let link_bits=bitcast<vec4u>(proxies[base+2u*n+3u]);
    // The pointer is a strictly negative numeric f32 integer. Decode the
    // magnitude as bits first, not via a float operation on a malformed link.
    let magnitude=link_bits.x&0x7fffffffu;
    let fields=bitcast<vec4f>(vec4u(magnitude,link_bits.y,link_bits.z,0u));
    if link_bits.w!=bitcast<u32>(70219.0) || (link_bits.x&0x80000000u)==0u ||
        magnitude<bitcast<u32>(1.0) || magnitude>bitcast<u32>(16777216.0) ||
        link_bits.y>bitcast<u32>(31.0) || link_bits.z<bitcast<u32>(1.0) ||
        link_bits.z>bitcast<u32>(480.0) ||
        !proxy_group_uint4(fields,16777216.0) {return 15u;}
    let pair=u32(fields.x)-1u;
    let packed=u32(fields.z);
    let lane_count=packed&63u;
    let shift=u32(fields.y);
    let ordinal=packed>>6u;
    if lane_count==0u || lane_count>32u || shift+count>lane_count || ordinal>=8u ||
        n>=pair || pair>=nodes || nodes-pair<14u {return 15u;}
    if (*cache).pair_plus_one!=pair+1u {
        let words=arrayLength(&proxies);
        if base>words || nodes>(words-base)/2u {return 15u;}
        if PT_AUDIT_PAGE==3u {pt_audit_proxy_groups.x++;}
        *cache=proxy_group_decode(seg,ro,base,pair);
    } else if PT_AUDIT_PAGE==3u {pt_audit_proxy_groups.y++;}
    if (*cache).count!=lane_count || n<(*cache).root || n>=(*cache).end {return 15u;}
    let witness=((*cache).members[ordinal>>1u]>>(12u*(ordinal&1u)))&4095u;
    if (witness&31u)!=n-(*cache).root || ((witness>>5u)&31u)!=shift ||
        (witness>>10u)+1u!=count {return 15u;}
    return (((*cache).bits>>shift)&15u) | (*cache).sphere_trust;
}

// Confirm world-space proposals against the actual descriptor. The extra
// sqrt(epsilon)-scale margin covers the near-tangent sqrt(discriminant):
// a near-unit ray has cross/dot residual error O(epsilon*(|oc|+r)^2).
// The separate envelope padding above covers cancellation in world endpoints.
fn proxy_segment_sphere_outside(seg:ProxySegment, sph:vec4f, ro:vec3f)->bool {
    if PROXY_SEGMENT_GROUPS &&
        any((bitcast<vec4u>(sph)&vec4u(0x7fffffffu))>=vec4u(bitcast<u32>(1e15))) {return false;}
    if !all(abs(sph)<vec4f(1e15)) {return false;}
    let oc=abs(ro-sph.xyz);
    let extent=abs(sph.w)+(1.0+max(oc.x,max(oc.y,oc.z))+abs(sph.w))*0.0078125;
    return any(sph.xyz-seg.hi>vec3f(extent)) || any(seg.lo-sph.xyz>vec3f(extent));
}

// Forward bounds and a rounded inverse may disagree on ill-conditioned
// transforms. A box can be dropped only when its EXACT shader-local ray
// stays outside the unit box on at least one axis, including arithmetic
// headroom for the slab divisions and the rounded local endpoint.
fn proxy_segment_box_outside(lo:vec3f, ld:vec3f, far:f32)->bool {
    if PROXY_SEGMENT_GROUPS {
        let limit=vec3u(bitcast<u32>(1e15));
        if any((bitcast<vec3u>(lo)&vec3u(0x7fffffffu))>=limit) ||
            any((bitcast<vec3u>(ld)&vec3u(0x7fffffffu))>=limit) {return false;}
    }
    let travel=ld*far;
    if !all(abs(lo)<vec3f(1e15)) || !all(abs(travel)<vec3f(1e15)) ||
        !all(abs(ld)<vec3f(1e15)) {return false;}
    let end=lo+travel;
    let extent=vec3f(0.5)+(vec3f(1.0)+abs(lo)+abs(travel))*0.000004;
    return any(min(lo,end)>extent) || any(max(lo,end) < -extent);
}

fn proxy_exact_test(shadow:bool) {
    if PT_AUDIT_PAGE == 1u { pt_audit_work.w++; }
    if shadow {
        if PT_AUDIT_PAGE == 3u || PT_AUDIT_PAGE == 5u { pt_audit_proxy.w++; }
    } else if PT_AUDIT_PAGE == 3u { pt_audit_proxy.y++; }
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

    let segment=proxy_segment(ro,rd,max_distance);
    var group_cache:ProxyGroupCache;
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
            let mask=proxy_leaf_mask(segment,ro,node_base,num_nodes,n,v0.xyz,v1.xyz,count,&group_cache);
            for (var k = 0u; k < count; k++) {
                let id = u32(ids[k]);
                let omit = (PROXY_SEGMENT_MASKS || PROXY_SEGMENT_GROUPS) && GE_HYBRID_RAY && (mask & (1u<<k))==0u;
                let order = (n << 2u) | k;
                if (id < num_spheres) {
                    if PROXY_SEGMENT_GROUPS && omit && (mask&16u)!=0u {
                        if PT_AUDIT_PAGE==3u {pt_audit_proxy_groups.z++;}
                        continue;
                    }
                    let sph = proxies[1u + id];
                    if omit && proxy_segment_sphere_outside(segment,sph,ro) {
                        if PROXY_SEGMENT_GROUPS && PT_AUDIT_PAGE==3u {pt_audit_proxy_groups.w++;}
                        continue;
                    }
                    proxy_exact_test(false);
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
                        proxy_exact_test(false);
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
                    if omit && inv[0].w != -1.0 && proxy_segment_box_outside(lo,ld,max_distance) {
                        if PROXY_SEGMENT_GROUPS && PT_AUDIT_PAGE==3u {pt_audit_proxy_groups.w++;}
                        continue;
                    }
                    proxy_exact_test(false);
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

    let segment=proxy_segment(ro,rd,t_max);
    var group_cache:ProxyGroupCache;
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
            let mask=proxy_leaf_mask(segment,ro,node_base,num_nodes,n,v0.xyz,v1.xyz,count,&group_cache);
            for (var k = 0u; k < count; k++) {
                let id = u32(ids[k]);
                let omit = (PROXY_SEGMENT_MASKS || PROXY_SEGMENT_GROUPS) && GE_HYBRID_RAY && (mask & (1u<<k))==0u;
                if (id < num_spheres) {
                    if PROXY_SEGMENT_GROUPS && omit && (mask&16u)!=0u {
                        if PT_AUDIT_PAGE==3u {pt_audit_proxy_groups.z++;}
                        continue;
                    }
                    let sph = proxies[1u + id];
                    if omit && proxy_segment_sphere_outside(segment,sph,ro) {
                        if PROXY_SEGMENT_GROUPS && PT_AUDIT_PAGE==3u {pt_audit_proxy_groups.w++;}
                        continue;
                    }
                    proxy_exact_test(true);
                    let t = proxy_sphere_candidate(sph,ro,rd,0.01);
                    if (t > 0.01 && t < t_max) {
                        return true;
                    }
                } else {
                    let base = 1u + num_spheres + (id - num_spheres) * 4u;
                    let tile = proxy_terrain_tile(base);
                    if tile != 0u {
                        proxy_exact_test(true);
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
                    if omit && inv[0].w != -1.0 && proxy_segment_box_outside(lo,ld,t_max) {
                        if PROXY_SEGMENT_GROUPS && PT_AUDIT_PAGE==3u {pt_audit_proxy_groups.w++;}
                        continue;
                    }
                    proxy_exact_test(true);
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
