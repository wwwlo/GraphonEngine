// Software triangle query. The legacy proxy buffer has a versioned
// vec4 arena immediately after its material table. Offsets are relative.
#import "proxy_shading.wgsl"
#import "alpha_hash.wgsl"
#import "triangle_intersect.wgsl"

@group(0) @binding(3) var rt_color_tex: texture_2d_array<f32>;
@group(0) @binding(4) var rt_material_sampler: sampler;
@group(0) @binding(6) var rt_data_tex: texture_2d_array<f32>;

const RT_MAGIC: u32 = 0x47525434u;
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
    cone_width: f32,
    cone_spread: f32,
}

fn rt_ray(origin: vec3f, direction: vec3f, limit: f32, mask: u32) -> Ray {
    return Ray(origin,direction,RT_MIN_T,limit,mask,0.0,0.0);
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
    shading_model: f32,
    custom_diffuse: vec3f,
    cone_width: f32,
    cone_spread: f32,
    front_face: bool,
    traversal: vec3u,
}

//%RT_QUERY_IMPLEMENTATION%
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
    uv_footprint: vec2f,
    normal: vec3f,
    tangent: vec3f,
    normal_layer: u32,
    view_direction: vec3f,
}

// UV gradients are covectors: transform them by inverse-transpose.
// The circular cone projects onto the triangle with a grazing-angle bound.
fn rt_uv_footprint(ray: Ray, t: f32, inv: mat4x4f, a: vec3f, b: vec3f, c: vec3f,
                   uv_a: vec2f, uv_b: vec2f, uv_c: vec2f) -> vec2f {
    let radius = max(0.0,ray.cone_width + ray.cone_spread*t*length(ray.direction));
    if (radius == 0.0) { return vec2f(0.0); }
    let e1=b-a;
    let e2=c-a;
    let n=cross(e1,e2);
    let nn=dot(n,n);
    if (nn <= 1e-30) { return vec2f(0.0); }
    let g1=cross(e2,n)/nn;
    let g2=cross(n,e1)/nn;
    let du=uv_b-uv_a;
    let dv=uv_c-uv_a;
    let gu=(transpose(inv)*vec4f(g1*du.x+g2*dv.x,0.0)).xyz;
    let gv=(transpose(inv)*vec4f(g1*du.y+g2*dv.y,0.0)).xyz;
    let gn=normalize((transpose(inv)*vec4f(n,0.0)).xyz);
    let grazing=max(abs(dot(gn,normalize(ray.direction))),0.05);
    return 2.0*radius/grazing*vec2f(length(gu),length(gv));
}

fn rt_texture_lod(footprint: vec2f, dimensions: vec2u, levels: u32) -> f32 {
    let texels=footprint*vec2f(dimensions);
    return clamp(log2(max(1.0,max(texels.x,texels.y))),0.0,f32(max(1u,levels)-1u));
}

fn rt_color_lod(footprint: vec2f) -> f32 {
    return rt_texture_lod(footprint,textureDimensions(rt_color_tex,0),textureNumLevels(rt_color_tex));
}
fn rt_data_lod(footprint: vec2f) -> f32 {
    return rt_texture_lod(footprint,textureDimensions(rt_data_tex,0),textureNumLevels(rt_data_tex));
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
                    value = textureSampleLevel(rt_color_tex,rt_material_sampler,a.xy,i32(layer),rt_color_lod(ctx.uv_footprint));
                }
            }
            case 27u: {
                let width = min(instruction.w,4u);
                let source_width = select(min(instruction.z,4u),4u,instruction.z==1u);
                value = a;
                for (var k = min(width,source_width); k < 4u; k += 1u) { value[k]=0.0; }
            }
            case 28u: { value=vec4f(ctx.normal,0.0); }
            case 29u: { value=vec4f(ctx.tangent,0.0); }
            case 30u: { value=vec4f(frame.params.x); }
            case 31u: { value=vec4f(frame.sun_dir.xyz,0.0); }
            case 32u: { value=vec4f(frame.sun_color.rgb*frame.sun_dir.w,0.0); }
            case 33u: { value=vec4f(ctx.view_direction,0.0); }
            case 34u,35u: {
                let layer=select(instruction.z,ctx.normal_layer,instruction.x==35u);
                value=vec4f(0.5,0.5,1.0,1.0);
                if (layer<textureNumLayers(rt_data_tex)) {
                    value=textureSampleLevel(rt_data_tex,rt_material_sampler,a.xy,i32(layer),rt_data_lod(ctx.uv_footprint));
                }
            }
            case 36u: { value=vec4f(normalize(a.xyz*2.0-1.0),0.0); }
            case 37u: {
                switch instruction.z { case 2u:{value=vec4f(normalize(a.xy),0.0,0.0);} case 3u:{value=vec4f(normalize(a.xyz),0.0);} default:{value=normalize(a);} }
            }
            case 38u: {
                switch instruction.w {case 2u:{value=vec4f(dot(a.xy,b.xy));} case 3u:{value=vec4f(dot(a.xyz,b.xyz));} default:{value=vec4f(dot(a,b));}}
            }
            case 39u: { value=vec4f(cross(a.xyz,b.xyz),0.0); }
            case 40u: { value=pow(a,b); }
            case 41u: { value=sqrt(a); }
            case 42u: { value=clamp(a,b,c); }
            default: { return fallback; }
        }
        regs[index]=value;
    }
    var result=regs[header.y];
    for (var k = min(header.z,4u); k < 4u; k += 1u) { result[k]=0.0; }
    if (!all(abs(result) <= vec4f(3.402823e38))) { return fallback; }
    return result;
}

// A single ray-hit material evaluator is shared by software intersections
// and native hardware candidates. The input triangle retains original ID.
fn rt_shade_candidate(base:u32,length_slots:u32,instance:u32,ray:Ray,
                      tri:vec4u,tuv:vec3f,any_hit:bool)->TriangleHit {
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
    var graph_custom = vec4u(0u);
    if (flags.z != 0u && flags.z < length_slots && length_slots-flags.z >= 3u) {
        graph_outputs = bitcast<vec4u>(proxies[base+flags.z]);
        graph_extra = bitcast<vec4u>(proxies[base+flags.z+1u]);
        graph_custom = bitcast<vec4u>(proxies[base+flags.z+2u]);
    }
    // Ray visibility for shadow queries; primary GI sees non-shadow casters.
    let visibility = RT_GEOMETRY_MASK | ((flags.y & 1u) << 1u);
    if ((visibility & ray.mask) == 0u) { return hit; }
    let lo = (inv * vec4f(ro,1.0)).xyz;
    let ld = (inv * vec4f(rd,0.0)).xyz;
    if (tuv.x<=0.0 || tri.w<instance_info.y || tri.w>=instance_info.z) {return hit;}
    if (max(tri.x,max(tri.y,tri.z))>=length_slots || length_slots-max(tri.x,max(tri.y,tri.z))<4u) {return hit;}
    let a=proxies[base+tri.x];
    let b=proxies[base+tri.y];
    let c=proxies[base+tri.z];
    // Opaque visibility queries need no UV, material or cone evaluation.
    if (any_hit && pbr.z <= 0.0 && (flags.y & 4u) == 0u) {
        hit.t=tuv.x;
        return hit;
    }
    let bary = vec3f(1.0-tuv.y-tuv.z,tuv.y,tuv.z);
    let na = proxies[base+tri.x+1u];
    let nb = proxies[base+tri.y+1u];
    let nc = proxies[base+tri.z+1u];
    let uv = vec2f(dot(vec3f(a.w,b.w,c.w),bary),dot(vec3f(na.w,nb.w,nc.w),bary));
    let color = rt_interpolate(proxies[base+tri.x+3u],proxies[base+tri.y+3u],proxies[base+tri.z+3u],bary);
    var tex = vec4f(1.0);
    var footprint=vec2f(0.0);
    var color_lod=0.0;
    var data_lod=0.0;
    if (any(layers!=vec4u(0u)) || flags.z!=0u) {
        footprint=rt_uv_footprint(ray,tuv.x,inv,a.xyz,b.xyz,c.xyz,vec2f(a.w,na.w),vec2f(b.w,nb.w),vec2f(c.w,nc.w));
        color_lod=rt_color_lod(footprint);
        if (!any_hit) { data_lod=rt_data_lod(footprint); }
    }
    let raw_n=na.xyz*bary.x+nb.xyz*bary.y+nc.xyz*bary.z;
    let world_n=(transpose(inv)*vec4f(raw_n,0.0)).xyz;
    let safe_n=select(vec3f(0.0,1.0,0.0),normalize(world_n),dot(world_n,world_n)>1e-20);
    var graph_ctx = RtGraphContext(uv,ro+rd*tuv.x,lo+ld*tuv.x,color,mat.rgb,pbr.x,mat.w,ext.x,layers.x,footprint,safe_n,vec3f(0.0),layers.y,-normalize(rd));
    let checker = (flags.y & 2u) != 0u;
    let hashed = (flags.y & 4u) != 0u;
    let alpha_test = pbr.z > 0.0 || hashed;
    // Explicit LOD: no screen derivatives are valid at secondary hits.
    if (!checker && layers.x > 0u && layers.x < textureNumLayers(rt_color_tex) && (!any_hit || alpha_test)) {
        tex = textureSampleLevel(rt_color_tex,rt_material_sampler,uv,i32(layers.x),color_lod);
    }
    if (alpha_test) {
        var alpha = tex.a;
        var cutoff = pbr.z;
        if (hashed) {
            if (!checker && layers.x > 0u && layers.x < textureNumLayers(rt_color_tex)) {
                alpha = textureSampleLevel(rt_color_tex,rt_material_sampler,uv,i32(layers.x),max(color_lod,ALPHA_CUT_MIP_FLOOR)).a;
            }
            // A fixed world-space footprint is the fallback until ray cones exist.
            cutoff = max(1e-6,hashed_alpha_hash(floor((ro+rd*tuv.x)*32.0)));
        }
        alpha *= color.a;
        if (graph_extra.x != 0u) {
            alpha = rt_graph_eval(base,length_slots,graph_extra.x,graph_ctx,vec4f(alpha)).x;
        }
        if (alpha < cutoff) { return hit; }
    }
    let best = tuv.x;
    hit.t = best;
    if (any_hit) { return hit; }
    var gn = normalize((transpose(inv)*vec4f(cross(b.xyz-a.xyz,c.xyz-a.xyz),0.0)).xyz);
    // Local winding is preserved by inverse transpose. Negative model
    // scales mirror both winding and the rasterizer's front-face convention.
    hit.front_face = dot(gn,rd) <= 0.0;
    if (!hit.front_face) { gn = -gn; }
    let local_n = na.xyz*bary.x+nb.xyz*bary.y+nc.xyz*bary.z;
    var sn = gn;
    if (dot(local_n,local_n) > 1e-12) {
        sn = normalize((transpose(inv)*vec4f(local_n,0.0)).xyz);
        if (dot(sn,gn) < 0.0) { sn = -sn; }
        if (dot(sn,rd) > 0.0) { sn = gn; }
    }
    graph_ctx.normal=sn;
    if ((layers.y > 0u && layers.y < textureNumLayers(rt_data_tex)) || graph_extra.z!=0u || flags.z!=0u) {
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
            graph_ctx.tangent=tn;
            var map_n=vec3f(0.0,0.0,1.0);
            if (layers.y>0u && layers.y<textureNumLayers(rt_data_tex)) { map_n=textureSampleLevel(rt_data_tex,rt_material_sampler,uv,i32(layers.y),data_lod).rgb*2.0-1.0; }
            if (graph_extra.z!=0u) { map_n=rt_graph_eval(base,length_slots,graph_extra.z,graph_ctx,vec4f(map_n,0.0)).xyz; }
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
        emissive = textureSampleLevel(rt_color_tex,rt_material_sampler,uv,i32(layers.w),color_lod).rgb;
    }
    var mr = vec2f(1.0);
    if (layers.z > 0u && layers.z < textureNumLayers(rt_data_tex)) {
        mr = textureSampleLevel(rt_data_tex,rt_material_sampler,uv,i32(layers.z),data_lod).gb;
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
    hit.shading_model=rt_graph_eval(base,length_slots,graph_extra.w,graph_ctx,vec4f(0.0)).x;
    hit.custom_diffuse=rt_graph_eval(base,length_slots,graph_custom.x,graph_ctx,vec4f(0.0)).rgb;
    hit.cone_width=max(0.0,ray.cone_width+ray.cone_spread*best*length(rd));
    hit.cone_spread=ray.cone_spread;

    return hit;
}

fn rt_blas(base: u32, length_slots: u32, instance: u32, ray: Ray,
           limit: f32, any_hit: bool, count_stats: bool) -> TriangleHit {
    var hit:TriangleHit;
    hit.t=-1.0;
    let i=base+instance;
    let inv=mat4x4f(proxies[i],proxies[i+1u],proxies[i+2u],proxies[i+3u]);
    let instance_info=bitcast<vec4u>(proxies[i+4u]);
    let flags=bitcast<vec4u>(proxies[i+9u]);
    let visibility=RT_GEOMETRY_MASK|((flags.y&1u)<<1u);
    if((visibility&ray.mask)==0u){return hit;}
    let lo=(inv*vec4f(ray.origin,1.0)).xyz;
    let ld=(inv*vec4f(ray.direction,0.0)).xyz;
    var stack: array<u32,32>;
    var sp = 1u;
    stack[0] = instance_info.x;
    var best = limit;
    while (sp > 0u) {
        sp -= 1u;
        let current = stack[sp];
        if (current == RT_END || current >= length_slots || length_slots-current < 3u) { continue; }
        if (count_stats) { hit.traversal.y+=1u; }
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
            if (count_stats) { hit.traversal.z+=1u; }
            let tuv = rt_triangle(lo,ld,a.xyz,b.xyz,c.xyz,ray.t_min,best);
            if (tuv.x <= 0.0) { continue; }
            let candidate=rt_shade_candidate(base,length_slots,instance,ray,tri,tuv,any_hit);
            if(candidate.t>0.0){
                best=candidate.t;
                let stats=hit.traversal;
                hit=candidate;
                hit.traversal=stats;
                if(any_hit){return hit;}
            }
        }
    }
    return hit;
}

fn rt_trace_impl(ray: Ray, any_hit: bool,count_stats:bool) -> TriangleHit {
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
    var stats=vec3u(0u);
    var best = limit;
    while (sp > 0u) {
        sp -= 1u;
        let current = stack[sp];
        if (current == RT_END || current >= header.z || header.z-current < 3u) { continue; }
        if (count_stats) { stats.x+=1u; }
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
            let candidate = rt_blas(base,header.z,instance,ray,best,any_hit,count_stats);
            if(count_stats) {stats+=candidate.traversal;}
            if (candidate.t > 0.0) {
                hit = candidate;
                best = candidate.t;
                if (any_hit) { hit.traversal=stats; return hit; }
            }
        }

    }
    hit.traversal=stats;
    return hit;
}

// Debug-only ray casting of node-box edges. The twelve edge prisms
// remain visible even for planar/degenerate boxes. Parent and leaf nodes
// use the same GPU bounds consumed by traversal.
fn rt_debug_box(ro:vec3f, rd:vec3f, lo:vec3f, hi:vec3f, ray_min:f32, limit:f32)->f32 {
    let pad=max((hi-lo)*0.012,vec3f(0.001));
    var best=limit;
    for(var axis=0u;axis<3u;axis+=1u){
        let b=(axis+1u)%3u;
        let c=(axis+2u)%3u;
        for(var edge=0u;edge<4u;edge+=1u){
            var low=lo-pad;
            var high=hi+pad;
            let v=select(lo[b],hi[b],(edge&1u)!=0u);
            let w=select(lo[c],hi[c],(edge&2u)!=0u);
            low[b]=v-pad[b]; high[b]=v+pad[b];
            low[c]=w-pad[c]; high[c]=w+pad[c];
            let t=rt_box_entry(ro,rd,low,high,ray_min,best);
            if(t>=0.0){best=min(best,t);}
        }
    }
    return best;
}
fn rt_debug_blas(base:u32,length_slots:u32,instance:u32,ray:Ray,limit:f32)->f32 {
    let i=base+instance;
    let inv=mat4x4f(proxies[i],proxies[i+1u],proxies[i+2u],proxies[i+3u]);
    let info=bitcast<vec4u>(proxies[i+4u]);
    let ro=(inv*vec4f(ray.origin,1.0)).xyz;
    let rd=(inv*vec4f(ray.direction,0.0)).xyz;
    var current=info.x;
    var best=limit;
    while(current!=RT_END && current<length_slots && length_slots-current>=3u){
        let n=base+current;
        let lo=proxies[n].xyz;
        let hi=proxies[n+1u].xyz;
        let node=bitcast<vec4u>(proxies[n+2u]);
        let escape=bitcast<u32>(proxies[n].w);
        let pad=max((hi-lo)*0.012,vec3f(0.001));
        if(node.y>=info.z || node.z<info.y || rt_box_entry(ro,rd,lo-pad,hi+pad,ray.t_min,best)<0.0){
            current=escape; continue;
        }
        best=rt_debug_box(ro,rd,lo,hi,ray.t_min,best);
        if(node.x==0u){current+=3u;}else{current=escape;}
    }
    return best;
}
fn rt_debug_bounds(ray:Ray,blas:bool)->f32 {
    if(!rt_enabled()){return -1.0;}
    let base=rt_base();
    let header=bitcast<vec4u>(proxies[base]);
    var current=header.y;
    var best=ray.t_max;
    while(current!=RT_END && current<header.z && header.z-current>=3u){
        let n=base+current;
        let lo=proxies[n].xyz;
        let hi=proxies[n+1u].xyz;
        let count=bitcast<u32>(proxies[n+2u].x);
        let escape=bitcast<u32>(proxies[n].w);
        let pad=max((hi-lo)*0.012,vec3f(0.001));
        if(rt_box_entry(ray.origin,ray.direction,lo-pad,hi+pad,ray.t_min,best)<0.0){
            current=escape;continue;
        }
        if(!blas){best=rt_debug_box(ray.origin,ray.direction,lo,hi,ray.t_min,best);}
        if(count==0u){current+=3u;}else{
            let instance=bitcast<u32>(proxies[n+1u].w);
            if(blas && instance<header.z && header.z-instance>=RT_INSTANCE_SLOTS){
                best=rt_debug_blas(base,header.z,instance,ray,best);
            }
            current=escape;
        }
    }
    return select(-1.0,best,best<ray.t_max);
}
//%RT_NATIVE_MODULE%
fn rt_trace(ray:Ray,any_hit:bool)->TriangleHit {
    //%RT_NATIVE_DISPATCH%
    return rt_trace_impl(ray,any_hit,false);
}
fn trace_closest(ray: Ray) -> TriangleHit { return rt_trace(ray,false); }
fn trace_any(ray: Ray) -> bool { return rt_trace(ray,true).t > 0.0; }
fn trace_surface(ray: Ray) -> TriangleHit { return trace_closest(ray); }

fn rt_direct_light(hit: TriangleHit, surface: vec3f) -> vec3f {
    var result = hit.emissive;
    if (hit.shading_model>=0.25) { return result+hit.custom_diffuse; }
    let n = hit.normal;
    let diffuse = hit.albedo*(1.0-hit.metallic);
    let origin = surface + hit.geometric_normal * 0.001;
    if (frame.sun_dir.w > 0.0) {
        let l = normalize(frame.sun_dir.xyz);
        let ndotl = max(dot(n,l),0.0);
        if (ndotl > 0.0 && dot(hit.geometric_normal,l) > 0.0 &&
            !trace_any(Ray(origin,l,RT_MIN_T,1e30,RT_SHADOW_MASK,hit.cone_width,hit.cone_spread))) {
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
        if (trace_any(Ray(origin,l,RT_MIN_T,dist,RT_SHADOW_MASK,hit.cone_width,hit.cone_spread))) { continue; }
        result += diffuse / PI * ndotl * pl.color.rgb *
            point_light_falloff(dist,r) * spot_factor(pl,l);
    }
    let hemi = mix(vec3f(0.32,0.26,0.20)*0.08,
                   vec3f(0.34,0.46,0.66)*0.12,n.y*0.5+0.5);
    return result + hemi*diffuse;
}
