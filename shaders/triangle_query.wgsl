// Software triangle query. The legacy proxy buffer has a versioned
// vec4 arena immediately after its material table. Offsets are relative.
#import "proxy_shading.wgsl"
#import "alpha_hash.wgsl"

@group(0) @binding(3) var rt_color_tex: texture_2d_array<f32>;
@group(0) @binding(4) var rt_material_sampler: sampler;
@group(0) @binding(6) var rt_data_tex: texture_2d_array<f32>;

const RT_MAGIC: u32 = 0x47525433u;
// CPU accepts baked trees at depth <= 30; generated median trees are shallower.
const RT_STACK_SIZE: u32 = 32u;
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

fn rt_box_entry(ro: vec3f, rd: vec3f, lo: vec3f, hi: vec3f, t_min: f32, limit: f32) -> f32 {
    var near_t = t_min;
    var far_t = limit;
    for (var a = 0u; a < 3u; a += 1u) {
        if (rd[a] == 0.0) {
            if (ro[a] < lo[a] || ro[a] > hi[a]) { return -1.0; }
        } else {
            let t0 = (lo[a] - ro[a]) / rd[a];
            let t1 = (hi[a] - ro[a]) / rd[a];
            near_t = max(near_t, min(t0,t1));
            far_t = min(far_t, max(t0,t1));
            if (near_t > far_t) { return -1.0; }
        }
    }
    return select(-1.0,near_t,far_t >= near_t);
}

// Dominant-axis shear (Woop/Benthin/Wald). Both triangles sharing an edge
// evaluate the same projected edge with opposite signs. Canonical operand
// order also avoids asymmetry if a backend contracts multiply/subtract.
fn rt_edge(a: vec2f, b: vec2f) -> f32 {
    if (a.x < b.x || (a.x == b.x && a.y <= b.y)) {
        return a.x*b.y-a.y*b.x;
    }
    return -(b.x*a.y-b.y*a.x);
}

// t, u, v; transformed direction deliberately remains unnormalized.
fn rt_triangle(ro: vec3f, rd: vec3f, a: vec3f, b: vec3f, c: vec3f, t_min: f32, limit: f32) -> vec3f {
    let d = abs(rd);
    var kz = 0u;
    if (d.y > d.x) { kz = 1u; }
    if (d.z > d[kz]) { kz = 2u; }
    if (rd[kz] == 0.0) { return vec3f(-1.0); }
    var kx = (kz+1u)%3u;
    var ky = (kx+1u)%3u;
    if (rd[kz] < 0.0) {
        let swap = kx;
        kx = ky;
        ky = swap;
    }
    let sx = rd[kx]/rd[kz];
    let sy = rd[ky]/rd[kz];
    let pa = a-ro;
    let pb = b-ro;
    let pc = c-ro;
    let ap = vec2f(pa[kx]-sx*pa[kz],pa[ky]-sy*pa[kz]);
    let bp = vec2f(pb[kx]-sx*pb[kz],pb[ky]-sy*pb[kz]);
    let cp = vec2f(pc[kx]-sx*pc[kz],pc[ky]-sy*pc[kz]);
    let wa = rt_edge(bp,cp);
    let wb = rt_edge(cp,ap);
    let wc = rt_edge(ap,bp);
    if ((min(wa,min(wb,wc)) < 0.0) && (max(wa,max(wb,wc)) > 0.0)) {
        return vec3f(-1.0);
    }
    let det = wa+wb+wc;
    if (det == 0.0) { return vec3f(-1.0); }
    let bary = vec3f(wa,wb,wc)/det;
    let t = dot(bary,vec3f(pa[kz],pb[kz],pc[kz]))/rd[kz];
    if (!(t > t_min && t < limit)) { return vec3f(-1.0); }
    return vec3f(t,bary.y,bary.z);
}

// A node's right child is the left child's escape link in preorder storage.
// Push only intersected children, far first so that the next pop is near.
fn rt_children(base: u32, length_slots: u32, current: u32, ro: vec3f, rd: vec3f,
               t_min: f32, limit: f32) -> vec2u {
    let left = current+3u;
    if (left >= length_slots || length_slots-left < 3u) { return vec2u(RT_END); }
    let right = bitcast<u32>(proxies[base+left].w);
    if (right <= left || right >= length_slots || length_slots-right < 3u) { return vec2u(RT_END); }
    let l = rt_box_entry(ro,rd,proxies[base+left].xyz,proxies[base+left+1u].xyz,t_min,limit);
    let r = rt_box_entry(ro,rd,proxies[base+right].xyz,proxies[base+right+1u].xyz,t_min,limit);
    if (l < 0.0) { return vec2u(select(right,RT_END,r < 0.0),RT_END); }
    if (r < 0.0) { return vec2u(left,RT_END); }
    return select(vec2u(right,left),vec2u(left,right),l <= r);
}

fn rt_interpolate(a: vec4f, b: vec4f, c: vec4f, bary: vec3f) -> vec4f {
    return a*bary.x+b*bary.y+c*bary.z;
}

// Ray-hit graph programs use the existing material arrays, and do not read
// screen/depth derivatives. Each output has its own validated bounded program.
const RT_GRAPH_REGS: u32 = 32u;
struct RtGraphContext {
    uv: vec2f,
    world: vec3f,
    local: vec3f,
    color: vec4f,
    albedo: vec3f,
    roughness: f32,
    metallic: f32,
    emissive: f32,
    texture_layer: u32,
}

fn rt_graph_eval(base: u32, length_slots: u32, program: u32, ctx: RtGraphContext, fallback: vec4f) -> vec4f {
    if (program == 0u || program >= length_slots) { return fallback; }
    let header = bitcast<vec4u>(proxies[base+program]);
    if (header.x == 0u || header.x > RT_GRAPH_REGS || header.y >= header.x ||
        1u+2u*header.x > length_slots-program) { return fallback; }
    var regs: array<vec4f,32>;
    for (var index = 0u; index < header.x; index += 1u) {
        let instruction = bitcast<vec4u>(proxies[base+program+1u+index*2u]);
        let payload = proxies[base+program+2u+index*2u];
        let a = regs[min(instruction.y,31u)];
        let b = regs[min(instruction.z,31u)];
        let c = regs[min(instruction.w,31u)];
        var value = vec4f(0.0);
        switch instruction.x {
            case 0u: { value = payload; }
            case 1u: { value = vec4f(ctx.uv,0.0,0.0); }
            case 2u: { value = vec4f(ctx.world,0.0); }
            case 3u: { value = vec4f(ctx.local,0.0); }
            case 4u: { value = ctx.color; }
            case 5u: { value = vec4f(ctx.albedo,0.0); }
            case 6u: { value = vec4f(ctx.roughness); }
            case 7u: { value = vec4f(ctx.metallic); }
            case 8u: { value = vec4f(ctx.emissive); }
            case 9u: { value = a+b; }
            case 10u: { value = a-b; }
            case 11u: { value = a*b; }
            case 12u: { value = a/b; }
            case 13u: { value = min(a,b); }
            case 14u: { value = max(a,b); }
            case 15u: { value = mix(a,b,c); }
            case 16u: { value = clamp(a,vec4f(0.0),vec4f(1.0)); }
            case 17u: { value = vec4f(1.0)-a; }
            case 18u: { value = abs(a); }
            case 19u: { value = fract(a); }
            case 20u: { value = floor(a); }
            case 21u: { value = sin(a); }
            case 22u: { value = cos(a); }
            case 23u: { value = vec4f(a[min(instruction.z,3u)]); }
            case 24u: {
                let width = bitcast<u32>(payload.y);
                value = vec4f(a.x,b.x,select(0.0,c.x,width>=3u),0.0);
                if (width==4u) { value.w = regs[min(bitcast<u32>(payload.x),31u)].x; }
            }
            case 25u,26u: {
                let layer = select(instruction.z,ctx.texture_layer,instruction.x==26u);
                value = vec4f(1.0);
                if (layer < textureNumLayers(rt_color_tex)) {
                    value = textureSampleLevel(rt_color_tex,rt_material_sampler,a.xy,i32(layer),0.0);
                }
            }
            case 27u: {
                let width = min(instruction.w,4u);
                let source_width = select(min(instruction.z,4u),4u,instruction.z==1u);
                value = a;
                for (var k = min(width,source_width); k < 4u; k += 1u) { value[k]=0.0; }
            }
            default: { return fallback; }
        }
        regs[index]=value;
    }
    var result=regs[header.y];
    for (var k = min(header.z,4u); k < 4u; k += 1u) { result[k]=0.0; }
    if (!all(abs(result) <= vec4f(3.402823e38))) { return fallback; }
    return result;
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
    var graph_outputs = vec4u(0u);
    var graph_extra = vec4u(0u);
    if (flags.z != 0u && flags.z < length_slots && length_slots-flags.z >= 2u) {
        graph_outputs = bitcast<vec4u>(proxies[base+flags.z]);
        graph_extra = bitcast<vec4u>(proxies[base+flags.z+1u]);
    }
    // Ray visibility for shadow queries; primary GI sees non-shadow casters.
    let visibility = RT_GEOMETRY_MASK | ((flags.y & 1u) << 1u);
    if ((visibility & ray.mask) == 0u) { return hit; }
    let lo = (inv * vec4f(ro,1.0)).xyz;
    let ld = (inv * vec4f(rd,0.0)).xyz;
    var stack: array<u32,32>;
    var sp = 1u;
    stack[0] = instance_info.x;
    var best = limit;
    while (sp > 0u) {
        sp -= 1u;
        let current = stack[sp];
        if (current == RT_END || current >= length_slots || length_slots-current < 3u) { continue; }
        let n = base + current;
        let v0 = proxies[n];
        let v1 = proxies[n+1u];
        let node_info = bitcast<vec4u>(proxies[n+2u]);
        let count = node_info.x;
        // A material section cannot intersect primitives outside its index range.
        if (node_info.y >= instance_info.z || node_info.z < instance_info.y) { continue; }
        if (rt_box_entry(lo,ld,v0.xyz,v1.xyz,ray.t_min,best) < 0.0) { continue; }
        if (count == 0u) {
            let children = rt_children(base,length_slots,current,lo,ld,ray.t_min,best);
            // Bound follows the CPU depth contract. No valid tree can overflow.
            if (children.y != RT_END && sp < RT_STACK_SIZE) {
                stack[sp] = children.y;
                sp += 1u;
            }
            if (children.x != RT_END && sp < RT_STACK_SIZE) {
                stack[sp] = children.x;
                sp += 1u;
            }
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
            let graph_ctx = RtGraphContext(uv,ro+rd*tuv.x,lo+ld*tuv.x,color,mat.rgb,pbr.x,mat.w,ext.x,layers.x);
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
                alpha *= color.a;
                if (graph_extra.x != 0u) {
                    alpha = rt_graph_eval(base,length_slots,graph_extra.x,graph_ctx,vec4f(alpha)).x;
                }
                if (alpha < cutoff) { continue; }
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
            if (graph_outputs.x != 0u) {
                albedo = rt_graph_eval(base,length_slots,graph_outputs.x,graph_ctx,vec4f(albedo,0.0)).rgb;
            }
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
            if (graph_extra.y != 0u) { hit.emissive = albedo*ext.x; }
            if (graph_outputs.w != 0u) {
                hit.emissive = rt_graph_eval(base,length_slots,graph_outputs.w,graph_ctx,vec4f(hit.emissive,0.0)).rgb;
            }
            var roughness = pbr.x*mr.x;
            var metallic = mat.w*mr.y;
            if (graph_outputs.y != 0u) { roughness = rt_graph_eval(base,length_slots,graph_outputs.y,graph_ctx,vec4f(roughness)).x; }
            if (graph_outputs.z != 0u) { metallic = rt_graph_eval(base,length_slots,graph_outputs.z,graph_ctx,vec4f(metallic)).x; }
            hit.roughness = clamp(roughness,0.0,1.0);
            hit.metallic = clamp(metallic,0.0,1.0);
            hit.transmission = ext.y;
            hit.ior = pbr.y;
        }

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
    var stack: array<u32,32>;
    var sp = 1u;
    stack[0] = header.y;
    var best = limit;
    while (sp > 0u) {
        sp -= 1u;
        let current = stack[sp];
        if (current == RT_END || current >= header.z || header.z-current < 3u) { continue; }
        let n = base + current;
        let v0 = proxies[n];
        let v1 = proxies[n+1u];
        let count = bitcast<u32>(proxies[n+2u].x);
        if (rt_box_entry(ro,rd,v0.xyz,v1.xyz,ray.t_min,best) < 0.0) { continue; }
        if (count == 0u) {
            let children = rt_children(base,header.z,current,ro,rd,ray.t_min,best);
            // Bound follows the CPU depth contract. No valid tree can overflow.
            if (children.y != RT_END && sp < RT_STACK_SIZE) {
                stack[sp] = children.y;
                sp += 1u;
            }
            if (children.x != RT_END && sp < RT_STACK_SIZE) {
                stack[sp] = children.x;
                sp += 1u;
            }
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
