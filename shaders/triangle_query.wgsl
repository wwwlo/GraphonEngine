// Software triangle query. The legacy proxy buffer has a versioned
// vec4 arena immediately after its material table. Offsets are relative.
#import "proxy_shading.wgsl"
#import "alpha_hash.wgsl"

@group(0) @binding(3) var rt_color_tex: texture_2d_array<f32>;
@group(0) @binding(4) var rt_material_sampler: sampler;
@group(0) @binding(6) var rt_data_tex: texture_2d_array<f32>;

const RT_MAGIC: u32 = 0x47525432u;
const RT_END: u32 = 0xffffffffu;
const RT_MIN_T: f32 = 0.0001;
const RT_INSTANCE_SLOTS: u32 = 10u;
const RT_GEOMETRY_MASK: u32 = 1u;
const RT_SHADOW_MASK: u32 = 2u;

struct Ray {
    origin: vec3f,
    direction: vec3f,
    t_min: f32,
    t_max: f32,
    mask: u32,
}

fn rt_ray(origin: vec3f, direction: vec3f, limit: f32, mask: u32) -> Ray {
    return Ray(origin,direction,RT_MIN_T,limit,mask);
}

struct TriangleHit {
    t: f32,
    object_id: vec2u,
    primitive: u32,
    bary: vec3f,
    normal: vec3f,
    geometric_normal: vec3f,
    uv: vec2f,
    albedo: vec3f,
    emissive: vec3f,
    metallic: f32,
    roughness: f32,
    transmission: f32,
    ior: f32,
}

fn rt_base() -> u32 {
    let h = proxies[0];
    return u32(h.w) + 3u * (u32(h.x) + u32(h.y));
}

fn rt_enabled() -> bool {
    let base = rt_base();
    if (base >= arrayLength(&proxies)) { return false; }
    let h = bitcast<vec4u>(proxies[base]);
    return h.x == RT_MAGIC && h.z > 0u && h.z <= arrayLength(&proxies) - base;
}

fn rt_box(ro: vec3f, rd: vec3f, lo: vec3f, hi: vec3f, t_min: f32, limit: f32) -> bool {
    var near_t = t_min;
    var far_t = limit;
    for (var a = 0u; a < 3u; a += 1u) {
        if (rd[a] == 0.0) {
            if (ro[a] < lo[a] || ro[a] > hi[a]) { return false; }
        } else {
            let t0 = (lo[a] - ro[a]) / rd[a];
            let t1 = (hi[a] - ro[a]) / rd[a];
            near_t = max(near_t, min(t0,t1));
            far_t = min(far_t, max(t0,t1));
            if (near_t > far_t) { return false; }
        }
    }
    return far_t >= near_t;
}

// t, u, v; transformed direction deliberately remains unnormalized.
fn rt_triangle(ro: vec3f, rd: vec3f, a: vec3f, b: vec3f, c: vec3f, t_min: f32, limit: f32) -> vec3f {
    let e1 = b - a;
    let e2 = c - a;
    let p = cross(rd, e2);
    let det = dot(e1,p);
    if (abs(det) <= 1e-12 * length(e1) * length(p)) { return vec3f(-1.0); }
    let s = ro - a;
    let u = dot(s,p) / det;
    if (u < 0.0 || u > 1.0) { return vec3f(-1.0); }
    let q = cross(s,e1);
    let v = dot(rd,q) / det;
    if (v < 0.0 || u + v > 1.0) { return vec3f(-1.0); }
    let t = dot(e2,q) / det;
    if (t <= t_min || t >= limit) { return vec3f(-1.0); }
    return vec3f(t,u,v);
}

fn rt_interpolate(a: vec4f, b: vec4f, c: vec4f, bary: vec3f) -> vec4f {
    return a*bary.x+b*bary.y+c*bary.z;
}

fn rt_blas(base: u32, length_slots: u32, instance: u32, ray: Ray,
           limit: f32, any_hit: bool) -> TriangleHit {
    let ro = ray.origin;
    let rd = ray.direction;
    var hit: TriangleHit;
    hit.t = -1.0;
    let i = base + instance;
    let inv = mat4x4f(proxies[i],proxies[i+1u],proxies[i+2u],proxies[i+3u]);
    let instance_info = bitcast<vec4u>(proxies[i+4u]);
    let mat = proxies[i+5u];
    let ext = proxies[i+6u];
    let pbr = proxies[i+7u];
    let layers = bitcast<vec4u>(proxies[i+8u]);
    let flags = bitcast<vec4u>(proxies[i+9u]);
    // Ray visibility for shadow queries; primary GI sees non-shadow casters.
    let visibility = RT_GEOMETRY_MASK | ((flags.y & 1u) << 1u);
    if ((visibility & ray.mask) == 0u) { return hit; }
    let lo = (inv * vec4f(ro,1.0)).xyz;
    let ld = (inv * vec4f(rd,0.0)).xyz;
    var current = instance_info.x;
    var best = limit;
    while (current != RT_END && current < length_slots && length_slots-current >= 3u) {
        let n = base + current;
        let v0 = proxies[n];
        let v1 = proxies[n+1u];
        let count = bitcast<u32>(proxies[n+2u].x);
        let escape = bitcast<u32>(v0.w);
        if (escape != RT_END && escape <= current) { return hit; }
        if (!rt_box(lo,ld,v0.xyz,v1.xyz,ray.t_min,best)) {
            current = escape;
            continue;
        }
        if (count == 0u) {
            current += 3u;
            continue;
        }
        let start = bitcast<u32>(v1.w);
        for (var j = 0u; j < count && start < length_slots && j < length_slots-start; j += 1u) {
            let tri = bitcast<vec4u>(proxies[base+start+j]);
            if (tri.w < instance_info.y || tri.w >= instance_info.z) { continue; }
            if (max(tri.x,max(tri.y,tri.z)) >= length_slots || length_slots-max(tri.x,max(tri.y,tri.z)) < 4u) { continue; }
            let a = proxies[base+tri.x];
            let b = proxies[base+tri.y];
            let c = proxies[base+tri.z];
            let tuv = rt_triangle(lo,ld,a.xyz,b.xyz,c.xyz,ray.t_min,best);
            if (tuv.x <= 0.0) { continue; }
            let bary = vec3f(1.0-tuv.y-tuv.z,tuv.y,tuv.z);
            let na = proxies[base+tri.x+1u];
            let nb = proxies[base+tri.y+1u];
            let nc = proxies[base+tri.z+1u];
            let uv = vec2f(dot(vec3f(a.w,b.w,c.w),bary),dot(vec3f(na.w,nb.w,nc.w),bary));
            let color = rt_interpolate(proxies[base+tri.x+3u],proxies[base+tri.y+3u],proxies[base+tri.z+3u],bary);
            var tex = vec4f(1.0);
            let checker = (flags.y & 2u) != 0u;
            let hashed = (flags.y & 4u) != 0u;
            let alpha_test = pbr.z > 0.0 || hashed;
            // Explicit LOD: no screen derivatives are valid at secondary hits.
            if (!checker && layers.x > 0u && layers.x < textureNumLayers(rt_color_tex) && (!any_hit || alpha_test)) {
                tex = textureSampleLevel(rt_color_tex,rt_material_sampler,uv,i32(layers.x),0.0);
            }
            if (alpha_test) {
                var alpha = tex.a;
                var cutoff = pbr.z;
                if (hashed) {
                    if (!checker && layers.x > 0u && layers.x < textureNumLayers(rt_color_tex)) {
                        alpha = textureSampleLevel(rt_color_tex,rt_material_sampler,uv,i32(layers.x),ALPHA_CUT_MIP_FLOOR).a;
                    }
                    // A fixed world-space footprint is the fallback until ray cones exist.
                    cutoff = max(1e-6,hashed_alpha_hash(floor((ro+rd*tuv.x)*32.0)));
                }
                if (alpha*color.a < cutoff) { continue; }
            }
            best = tuv.x;
            hit.t = best;
            if (any_hit) { return hit; }
            var gn = normalize((transpose(inv)*vec4f(cross(b.xyz-a.xyz,c.xyz-a.xyz),0.0)).xyz);
            if (dot(gn,rd) > 0.0) { gn = -gn; }
            let local_n = na.xyz*bary.x+nb.xyz*bary.y+nc.xyz*bary.z;
            var sn = gn;
            if (dot(local_n,local_n) > 1e-12) {
                sn = normalize((transpose(inv)*vec4f(local_n,0.0)).xyz);
                if (dot(sn,gn) < 0.0) { sn = -sn; }
                if (dot(sn,rd) > 0.0) { sn = gn; }
            }
            if (layers.y > 0u && layers.y < textureNumLayers(rt_data_tex)) {
                let local_t = rt_interpolate(proxies[base+tri.x+2u],proxies[base+tri.y+2u],proxies[base+tri.z+2u],bary);
                // Object-to-world tangent = inverse(inv_linear) * tangent.
                // Compute via cofactor vectors (WGSL has no matrix inverse).
                let x = inv[0].xyz;
                let y = inv[1].xyz;
                let z = inv[2].xyz;
                let det = dot(x,cross(y,z));
                let tangent_world = vec3f(dot(cross(y,z),local_t.xyz),dot(cross(z,x),local_t.xyz),dot(cross(x,y),local_t.xyz)) * sign(det);
                let tangent = tangent_world-sn*dot(sn,tangent_world);
                if (dot(tangent,tangent) > 1e-12) {
                    let tn = normalize(tangent);
                    let bn = normalize(cross(sn,tn))*sign(local_t.w)*sign(det);
                    let map_n = textureSampleLevel(rt_data_tex,rt_material_sampler,uv,i32(layers.y),0.0).rgb*2.0-1.0;
                    let mapped = tn*map_n.x+bn*map_n.y+sn*map_n.z;
                    if (dot(mapped,mapped)>1e-12 && dot(mapped,gn)>0.0 && dot(mapped,rd)<0.0) { sn = normalize(mapped); }
                }
            }
            var albedo = mat.rgb*tex.rgb;
            if (checker) {
                let p = ro+rd*best;
                let n_abs = abs(gn);
                let uv_xy = select(p.xz,p.yz,n_abs.x>n_abs.y);
                let xy = select(uv_xy,p.xy,n_abs.z>max(n_abs.x,n_abs.y));
                let c0 = floor(xy.x*1.5)+floor(xy.y*1.5);
                albedo = vec3f(select(0.32,0.85,fract(c0*0.5)<0.5));
            }
            albedo *= color.rgb;
            var emissive = albedo;
            if (layers.w > 0u && layers.w < textureNumLayers(rt_color_tex)) {
                emissive = textureSampleLevel(rt_color_tex,rt_material_sampler,uv,i32(layers.w),0.0).rgb;
            }
            var mr = vec2f(1.0);
            if (layers.z > 0u && layers.z < textureNumLayers(rt_data_tex)) {
                mr = textureSampleLevel(rt_data_tex,rt_material_sampler,uv,i32(layers.z),0.0).gb;
            }
            hit.normal = sn;
            hit.geometric_normal = gn;
            hit.bary = bary;
            hit.uv = uv;
            hit.object_id = vec2u(instance_info.w,flags.x);
            hit.primitive = tri.w;
            hit.albedo = albedo;
            hit.emissive = emissive*ext.x;
            hit.roughness = clamp(pbr.x*mr.x,0.0,1.0);
            hit.metallic = clamp(mat.w*mr.y,0.0,1.0);
            hit.transmission = ext.y;
            hit.ior = pbr.y;
        }
        current = escape;
    }
    return hit;
}

fn rt_trace(ray: Ray, any_hit: bool) -> TriangleHit {
    let ro = ray.origin;
    let rd = ray.direction;
    let limit = ray.t_max;
    var hit: TriangleHit;
    hit.t = -1.0;
    if (!rt_enabled() || ray.t_max <= ray.t_min || dot(rd,rd) <= 0.0) { return hit; }
    let base = rt_base();
    let header = bitcast<vec4u>(proxies[base]);
    var current = header.y;
    var best = limit;
    while (current != RT_END && current < header.z && header.z-current >= 3u) {
        let n = base + current;
        let v0 = proxies[n];
        let v1 = proxies[n+1u];
        let count = bitcast<u32>(proxies[n+2u].x);
        let escape = bitcast<u32>(v0.w);
        if (escape != RT_END && escape <= current) { return hit; }
        if (!rt_box(ro,rd,v0.xyz,v1.xyz,ray.t_min,best)) {
            current = escape;
            continue;
        }
        if (count == 0u) {
            current += 3u;
            continue;
        }
        let instance = bitcast<u32>(v1.w);
        if (instance < header.z && header.z-instance >= RT_INSTANCE_SLOTS) {
            let candidate = rt_blas(base,header.z,instance,ray,best,any_hit);
            if (candidate.t > 0.0) {
                hit = candidate;
                best = candidate.t;
                if (any_hit) { return hit; }
            }
        }
        current = escape;
    }
    return hit;
}

fn trace_closest(ray: Ray) -> TriangleHit { return rt_trace(ray,false); }
fn trace_any(ray: Ray) -> bool { return rt_trace(ray,true).t > 0.0; }
fn trace_surface(ray: Ray) -> TriangleHit { return trace_closest(ray); }

fn rt_direct_light(hit: TriangleHit, surface: vec3f) -> vec3f {
    var result = hit.emissive;
    let n = hit.normal;
    let diffuse = hit.albedo*(1.0-hit.metallic);
    let origin = surface + hit.geometric_normal * 0.001;
    if (frame.sun_dir.w > 0.0) {
        let l = normalize(frame.sun_dir.xyz);
        let ndotl = max(dot(n,l),0.0);
        if (ndotl > 0.0 && dot(hit.geometric_normal,l) > 0.0 &&
            !trace_any(rt_ray(origin,l,1e30,RT_SHADOW_MASK))) {
            result += diffuse / PI * frame.sun_color.rgb * frame.sun_dir.w * ndotl;
        }
    }
    for (var j = 0u; j < min(u32(frame.params.w + 0.5),32u); j += 1u) {
        let pl = point_lights[j];
        let to_light = pl.pos_radius.xyz - origin;
        let dist = length(to_light);
        let r = pl.pos_radius.w;
        if (dist >= r || dist <= RT_MIN_T) { continue; }
        let l = to_light / dist;
        let ndotl = max(dot(n,l),0.0);
        if (ndotl <= 0.0 || dot(hit.geometric_normal,l) <= 0.0) { continue; }
        if (trace_any(rt_ray(origin,l,dist,RT_SHADOW_MASK))) { continue; }
        result += diffuse / PI * ndotl * pl.color.rgb *
            point_light_falloff(dist,r) * spot_factor(pl,l);
    }
    let hemi = mix(vec3f(0.32,0.26,0.20)*0.08,
                   vec3f(0.34,0.46,0.66)*0.12,n.y*0.5+0.5);
    return result + hemi*diffuse;
}
