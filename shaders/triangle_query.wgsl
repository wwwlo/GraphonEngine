// Software triangle query. The legacy proxy buffer has a versioned
// vec4 arena immediately after its material table. Offsets are relative.
#import "proxy_shading.wgsl"
#import "alpha_hash.wgsl"
#import "triangle_intersect.wgsl"

@group(0) @binding(3) var material_tex: texture_2d_array<f32>;
@group(0) @binding(4) var rt_material_sampler: sampler;
@group(0) @binding(6) var material_data_tex: texture_2d_array<f32>;

const RT_MAGIC: u32 = 0x47525434u;
// CPU accepts baked trees at depth <= 30; generated median trees are shallower.
// At most 7 pending siblings per three binary levels (depth <= 30).
const RT_STACK_SIZE: u32 = 80u;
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

#import "triangle_wide_query.wgsl"

fn rt_interpolate(a: vec4f, b: vec4f, c: vec4f, bary: vec3f) -> vec4f {
    return a*bary.x+b*bary.y+c*bary.z;
}

// Ray-hit graph programs use the existing material arrays, and do not read
// screen/depth derivatives. Each output has its own validated bounded program.
const RT_GRAPH_REGS: u32 = 32u;
const RT_GRAPH_MAX_INSTRUCTIONS: u32 = 512u;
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

fn rt_color_lod(footprint: vec2f, layer: u32) -> f32 {
    return rt_texture_lod(footprint,sg_material_dimensions(material_tex,i32(layer),0u),sg_material_levels(material_tex,i32(layer)));
}
fn rt_data_lod(footprint: vec2f, layer: u32) -> f32 {
    return rt_texture_lod(footprint,sg_material_dimensions(material_data_tex,i32(layer),0u),sg_material_levels(material_data_tex,i32(layer)));
}

fn rt_graph_eval(base: u32, length_slots: u32, program: u32, ctx: RtGraphContext, fallback: vec4f) -> vec4f {
    if (program == 0u || program >= length_slots) { return fallback; }
    let header = bitcast<vec4u>(proxies[base+program]);
    if (header.x == 0u || header.x > RT_GRAPH_MAX_INSTRUCTIONS || header.y >= RT_GRAPH_REGS ||
        1u+2u*header.x > length_slots-program) { return fallback; }
    var regs: array<vec4f,32>;
    for (var index = 0u; index < header.x; index += 1u) {
        let instruction = bitcast<vec4u>(proxies[base+program+1u+index*2u]);
        let payload = proxies[base+program+2u+index*2u];
        let opcode = instruction.x & 255u;
        let dst = instruction.x >> 8u;
        if dst >= RT_GRAPH_REGS { return fallback; }
        let a = regs[min(instruction.y,31u)];
        let b = regs[min(instruction.z,31u)];
        let c = regs[min(instruction.w,31u)];
        var value = vec4f(0.0);
        switch opcode {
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
                let layer = select(instruction.z,ctx.texture_layer,opcode==26u);
                value = vec4f(1.0);
                if (layer < textureNumLayers(material_tex)) {
                    let mode=bitcast<u32>(payload.y);
                    let lod=rt_color_lod(ctx.uv_footprint, layer);
                    if mode==3u { value=textureSampleGrad(material_tex,rt_material_sampler,a.xy,i32(layer),c.xy,regs[min(bitcast<u32>(payload.x),31u)].xy); }
                    else {value=textureSampleLevel(material_tex,rt_material_sampler,a.xy,i32(layer),select(select(lod,lod+c.x,mode==2u),c.x,mode==1u));}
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
                let layer=select(instruction.z,ctx.normal_layer,opcode==35u);
                value=vec4f(0.5,0.5,1.0,1.0);
                if (layer<textureNumLayers(material_data_tex)) {
                    let mode=bitcast<u32>(payload.y);
                    let lod=rt_data_lod(ctx.uv_footprint, layer);
                    if mode==3u {value=textureSampleGrad(material_data_tex,rt_material_sampler,a.xy,i32(layer),c.xy,regs[min(bitcast<u32>(payload.x),31u)].xy);}
                    else {value=textureSampleLevel(material_data_tex,rt_material_sampler,a.xy,i32(layer),select(select(lod,lod+c.x,mode==2u),c.x,mode==1u));}
                }
            }
            case 36u: {
                // Older programs used zero source tags: retain their RGB-only ABI.
                var n = graphon_tangent_decode(a.xyz, false);
                if instruction.w != 0u {
                    let layer = select(instruction.z, ctx.normal_layer, instruction.w == 2u);
                    if layer < textureNumLayers(material_data_tex) {
                        n = sg_material_normal(material_data_tex, i32(layer), a.xyz);
                    }
                }
                value=vec4f(n,0.0);
            }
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
            case 43u: {value=tan(a);}
            case 44u: {value=exp(a);}
            case 45u: {value=exp2(a);}
            case 46u: {value=log(a);}
            case 47u: {value=log2(a);}
            case 48u: {value=inverseSqrt(a);}
            case 49u: {value=sign(a);}
            case 50u: {value=ceil(a);}
            case 51u: {value=round(a);}
            case 52u: {value=trunc(a);}
            case 53u: {value=atan(a);}
            case 54u: {value=asin(a);}
            case 55u: {value=acos(a);}
            case 56u: {value=a-b*floor(a/b);}
            case 57u: {value=step(a,b);}
            case 58u: {value=atan2(a,b);}
            case 59u: {value=smoothstep(a,b,c);}
            case 60u: {switch instruction.z {case 1u:{value=vec4f(abs(a.x));} case 2u:{value=vec4f(length(a.xy));} case 3u:{value=vec4f(length(a.xyz));} default:{value=vec4f(length(a));}}}
            case 61u: {switch instruction.w {case 1u:{value=vec4f(abs(a.x-b.x));} case 2u:{value=vec4f(distance(a.xy,b.xy));} case 3u:{value=vec4f(distance(a.xyz,b.xyz));} default:{value=vec4f(distance(a,b));}}}
            case 62u: {switch instruction.w {case 2u:{value=vec4f(reflect(a.xy,b.xy),0.0,0.0);} case 3u:{value=vec4f(reflect(a.xyz,b.xyz),0.0);} default:{value=reflect(a,b);}}}
            case 63u: {value=vec4f(refract(a.xyz,b.xyz,c.x),0.0);}
            case 64u: {let word=min(instruction.y,15u);let raw=frame.globals[word/4u][word%4u];switch instruction.z {case 1u:{value=vec4f(f32(bitcast<i32>(raw)));}case 2u:{value=vec4f(f32(bitcast<u32>(raw)));}default:{value=vec4f(raw);}}}
            default: { return fallback; }
        }
        regs[dst]=value;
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
    if (any(layers!=vec4u(0u)) || flags.z!=0u) {
        footprint=rt_uv_footprint(ray,tuv.x,inv,a.xyz,b.xyz,c.xyz,vec2f(a.w,na.w),vec2f(b.w,nb.w),vec2f(c.w,nc.w));
    }
    let raw_n=na.xyz*bary.x+nb.xyz*bary.y+nc.xyz*bary.z;
    let world_n=(transpose(inv)*vec4f(raw_n,0.0)).xyz;
    let safe_n=select(vec3f(0.0,1.0,0.0),normalize(world_n),dot(world_n,world_n)>1e-20);
    var graph_ctx = RtGraphContext(uv,ro+rd*tuv.x,lo+ld*tuv.x,color,mat.rgb,pbr.x,mat.w,ext.x,layers.x,footprint,safe_n,vec3f(0.0),layers.y,-normalize(rd));
    let checker = (flags.y & 2u) != 0u;
    let hashed = (flags.y & 4u) != 0u;
    let alpha_test = pbr.z > 0.0 || hashed;
    // Explicit LOD: no implicit screen derivatives at secondary hits.
    if (!checker && layers.x > 0u && layers.x < textureNumLayers(material_tex) && (!any_hit || alpha_test)) {
        tex = textureSampleLevel(material_tex,rt_material_sampler,uv,i32(layers.x),rt_color_lod(footprint, layers.x));
    }
    var alpha = tex.a;
    var cutoff = pbr.z;
    if (hashed) {
        if (!checker && layers.x > 0u && layers.x < textureNumLayers(material_tex)) {
            alpha = textureSampleLevel(material_tex,rt_material_sampler,uv,i32(layers.x),max(rt_color_lod(footprint, layers.x),ALPHA_CUT_MIP_FLOOR)).a;
        }
        cutoff = max(1e-6,hashed_alpha_hash(floor((ro+rd*tuv.x)*32.0)));
        if frame.dither.y > 0.5 {
            cutoff = frame_dither_position_threshold(ro+rd*tuv.x, DITHER_ALPHA_CELLS_PER_METRE, 0u);
        }
    }
    alpha *= color.a;
    if (alpha_test && graph_extra.x == 0u && alpha < cutoff) { return hit; }
    if (any_hit && (!alpha_test || graph_extra.x == 0u)) {
        hit.t = tuv.x;
        return hit;
    }

    let best = tuv.x;
    var gn = normalize((transpose(inv)*vec4f(cross(b.xyz-a.xyz,c.xyz-a.xyz),0.0)).xyz);
    // Preserve local winding and orient shading normals against the ray.
    hit.front_face = dot(gn,rd) <= 0.0;
    if (!hit.front_face) { gn = -gn; }
    let local_n = raw_n;
    var sn = gn;
    if (dot(local_n,local_n) > 1e-12) {
        sn = normalize(world_n);
        if (dot(sn,gn) < 0.0) { sn = -sn; }
        if (dot(sn,rd) > 0.0) { sn = gn; }
    }
    graph_ctx.normal = sn;
    var tn = vec3f(0.0);
    var bn = vec3f(0.0);
    var map_n = vec3f(0.0,0.0,1.0);
    var has_tangent = false;
    if ((layers.y > 0u && layers.y < textureNumLayers(material_data_tex)) || flags.z!=0u) {
        let local_t = rt_interpolate(proxies[base+tri.x+2u],proxies[base+tri.y+2u],proxies[base+tri.z+2u],bary);
        let x = inv[0].xyz;
        let y = inv[1].xyz;
        let z = inv[2].xyz;
        let det = dot(x,cross(y,z));
        let tangent_world = vec3f(dot(cross(y,z),local_t.xyz),dot(cross(z,x),local_t.xyz),dot(cross(x,y),local_t.xyz)) * sign(det);
        let tangent = tangent_world-sn*dot(sn,tangent_world);
        if (dot(tangent,tangent) > 1e-12) {
            has_tangent = true;
            tn = normalize(tangent);
            bn = normalize(cross(sn,tn))*sign(local_t.w)*sign(det);
            graph_ctx.tangent=tn;
            if (!any_hit && layers.y>0u && layers.y<textureNumLayers(material_data_tex)) {
                map_n=sg_material_normal(material_data_tex, i32(layers.y),
                    textureSampleLevel(material_data_tex,rt_material_sampler,uv,i32(layers.y),rt_data_lod(footprint, layers.y)).rgb);
            }
        }
    }

    var albedo = mat.rgb*tex.rgb;
    var emissive = albedo;
    var mr = vec2f(1.0);
    let has_emissive_tex = layers.w > 0u && layers.w < textureNumLayers(material_tex);
    if (!any_hit) {
        if (checker) {
            let p = ro+rd*best;
            let n_abs = abs(gn);
            let uv_xy = select(p.xz,p.yz,n_abs.x>n_abs.y);
            let xy = select(uv_xy,p.xy,n_abs.z>max(n_abs.x,n_abs.y));
            let c0 = floor(xy.x*1.5)+floor(xy.y*1.5);
            albedo = vec3f(select(0.32,0.85,fract(c0*0.5)<0.5));
        }
        albedo *= color.rgb;
        emissive = albedo;
        if (has_emissive_tex) {
            emissive = textureSampleLevel(material_tex,rt_material_sampler,uv,i32(layers.w),rt_color_lod(footprint, layers.w)).rgb;
        }
        if (layers.z > 0u && layers.z < textureNumLayers(material_data_tex)) {
            mr = textureSampleLevel(material_data_tex,rt_material_sampler,uv,i32(layers.z),rt_data_lod(footprint, layers.z)).gb;
        }
    }
    let programs = array<u32,8>(graph_extra.x,graph_extra.z,graph_outputs.x,
        graph_outputs.y,graph_outputs.z,graph_outputs.w,graph_extra.w,graph_custom.x);
    var values = array<vec4f,8>(vec4f(alpha),vec4f(map_n,0.0),vec4f(albedo,0.0),
        vec4f(pbr.x*mr.x),vec4f(mat.w*mr.y),vec4f(emissive*ext.x,0.0),vec4f(0.0),vec4f(0.0));
    // Keep a single interpreter call site. GPU drivers otherwise inline the
    // complete instruction switch independently for every surface output.
    let output_count = select(8u,1u,any_hit);
    for (var output=0u; output<output_count; output+=1u) {
        if (output==0u && !alpha_test) { continue; }
        if (output==1u && !has_tangent) { continue; }
        if (output==5u && (!has_emissive_tex || graph_extra.y!=0u)) {
            values[output]=vec4f(values[2].rgb*ext.x,0.0);
        }
        if (programs[output]!=0u) {
            values[output]=rt_graph_eval(base,length_slots,programs[output],graph_ctx,values[output]);
        }
        if (output==0u && values[output].x<cutoff) { return hit; }
    }
    hit.t = best;
    if (any_hit) { return hit; }
    if (has_tangent) {
        map_n=values[1].xyz;
        let mapped = tn*map_n.x+bn*map_n.y+sn*map_n.z;
        if (dot(mapped,mapped)>1e-12 && dot(mapped,gn)>0.0 && dot(mapped,rd)<0.0) { sn = normalize(mapped); }
    }
    hit.normal = sn;
    hit.geometric_normal = gn;
    hit.bary = bary;
    hit.uv = uv;
    hit.object_id = vec2u(instance_info.w,flags.x);
    hit.primitive = tri.w;
    hit.albedo = values[2].rgb;
    hit.emissive = values[5].rgb;
    hit.roughness = clamp(values[3].x,0.0,1.0);
    hit.metallic = clamp(values[4].x,0.0,1.0);
    hit.transmission = ext.y;
    hit.ior = pbr.y;
    hit.shading_model=values[6].x;
    hit.custom_diffuse=values[7].rgb;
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
    var stack: array<u32,RT_STACK_SIZE>;
    var sp = 1u;
    stack[0] = instance_info.x;
    let wide_tree=rt_wide_tree(base,length_slots,instance_info.x);
    var best = limit;
    while (sp > 0u) {
        sp -= 1u;
        let current = stack[sp];
        if (current == RT_END || current >= length_slots || length_slots-current < 3u) { continue; }
        if PT_AUDIT_PAGE == 1u { pt_audit_work.z++; }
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
            if RT_WIDE_ENABLED && wide_tree.y!=0u {
                let children=rt_wide_children(base,wide_tree,current,lo,ld,ray.t_min,best);
                if children.valid && sp+children.count<=RT_STACK_SIZE {
                    for(var k=children.count;k>0u;k-=1u) {
                        stack[sp]=children.nodes[k-1u];
                        sp+=1u;
                    }
                    continue;
                }
            }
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
            if PT_AUDIT_PAGE == 1u { pt_audit_work.w++; }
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

// A frontier is a complete cut of this dispatch's binary TLAS, not a list
// of objects. A leaf or a subtree which did not fit stays in the cut. Four
// bits therefore cover arbitrarily large scenes without dropping geometry.
// Loaded once per shaded receiver and reused by its finite punctual segments.
const RT_SEGMENT_MASKS: bool = false;
struct RtSegmentFrontier {
    roots: vec4u,
    low: array<vec3f,4>,
    high: array<vec3f,4>,
    count: u32,
}

fn rt_frontier_split(base:u32, slots:u32, at:u32, cut:ptr<function,RtSegmentFrontier>) -> bool {
    let n=(*cut).roots[at];
    if n>=slots || slots-n<3u {return false;}
    if bitcast<u32>(proxies[base+n+2u].x)!=0u {return true;}
    let left=n+3u;
    if left>=slots || slots-left<3u {return false;}
    let right=bitcast<u32>(proxies[base+left].w);
    if right<=left || right>=slots || slots-right<3u || (*cut).count>=4u {return false;}
    (*cut).roots[at]=left;
    (*cut).roots[(*cut).count]=right;
    (*cut).count+=1u;
    return true;
}

fn rt_segment_frontier() -> RtSegmentFrontier {
    var cut:RtSegmentFrontier;
    if !rt_enabled() {return cut;}
    let base=rt_base();
    let h=bitcast<vec4u>(proxies[base]);
    cut.roots.x=h.y;
    cut.count=1u;
    var ok=rt_frontier_split(base,h.z,0u,&cut);
    if ok && cut.count==2u {
        // Split the original children, not their newly appended grandchildren.
        ok=rt_frontier_split(base,h.z,1u,&cut);
        if ok {ok=rt_frontier_split(base,h.z,0u,&cut);}
    }
    if !ok {cut.count=0u; return cut;}
    for(var i=0u;i<cut.count;i++) {
        let n=base+cut.roots[i];
        cut.low[i]=proxies[n].xyz;
        cut.high[i]=proxies[n+1u].xyz;
        if !all(cut.low[i]<=cut.high[i]) {cut.count=0u;break;}
    }
    return cut;
}

// Only strict separation on a world axis is a proof. Equality, thin boxes,
// diagonal overlap, non-finite math and unbounded rays are never clear by
// assumption. Pad the endpoint multiply/add including cancellation; take
// the convex hull with the original (already biased) origin, not t_min.
fn rt_segment_candidates(ray:Ray,cut:ptr<function,RtSegmentFrontier>) -> u32 {
    if (*cut).count==0u || (*cut).count>4u || !(ray.t_max>ray.t_min && ray.t_max<1e12) || ray.t_min<0.0 {return RT_END;}
    let delta=ray.direction*ray.t_max;
    let start=ray.origin;
    let end=start+delta;
    let magnitude=max(abs(start),abs(delta));
    if !all(magnitude<vec3f(1e12)) || !all(abs(end)<vec3f(1e12)) {return RT_END;}
    let pad=magnitude*2e-6+vec3f(1e-5);
    let lo=min(start,end)-pad;
    let hi=max(start,end)+pad;
    var mask=0u;
    for(var i=0u;i<(*cut).count;i++) {
        if !any(hi<(*cut).low[i]) && !any(lo>(*cut).high[i]) {mask|=1u<<i;}
    }
    // With no pruning the ordinary near-first traversal is cheaper.
    return select(mask,RT_END, mask==((1u<<(*cut).count)-1u));
}

fn rt_trace_seeded(ray:Ray, any_hit:bool, count_stats:bool, roots:vec4u, mask:u32) -> TriangleHit {
    let ro = ray.origin;
    let rd = ray.direction;
    let limit = ray.t_max;
    var hit: TriangleHit;
    hit.t = -1.0;
    if (!rt_enabled() || ray.t_max <= ray.t_min || dot(rd,rd) <= 0.0) { return hit; }
    let base = rt_base();
    let header = bitcast<vec4u>(proxies[base]);
    var stack: array<u32,RT_STACK_SIZE>;
    var sp=0u;
    if mask==RT_END {
        stack[0]=header.y;
        sp=1u;
    } else {
        for(var i=0u;i<4u;i++) {
            if (mask&(1u<<i))!=0u {stack[sp]=roots[i];sp++;}
        }
    }
    let wide_tree=rt_wide_tree(base,header.z,header.y);
    var stats=vec3u(0u);
    var best = limit;
    while (sp > 0u) {
        sp -= 1u;
        let current = stack[sp];
        if (current == RT_END || current >= header.z || header.z-current < 3u) { continue; }
        if PT_AUDIT_PAGE == 1u { pt_audit_work.y++; }
        if (count_stats) { stats.x+=1u; }
        let n = base + current;
        let v0 = proxies[n];
        let v1 = proxies[n+1u];
        let count = bitcast<u32>(proxies[n+2u].x);
        if (rt_box_entry(ro,rd,v0.xyz,v1.xyz,ray.t_min,best) < 0.0) { continue; }
        if (count == 0u) {
            if RT_WIDE_ENABLED && wide_tree.y!=0u {
                let children=rt_wide_children(base,wide_tree,current,ro,rd,ray.t_min,best);
                if children.valid && sp+children.count<=RT_STACK_SIZE {
                    for(var k=children.count;k>0u;k-=1u) {
                        stack[sp]=children.nodes[k-1u];
                        sp+=1u;
                    }
                    continue;
                }
            }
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

fn rt_trace_impl(ray:Ray,any_hit:bool,count_stats:bool)->TriangleHit {
    return rt_trace_seeded(ray,any_hit,count_stats,vec4u(0u),RT_END);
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
fn rt_trace_masked(ray:Ray,any_hit:bool,roots:vec4u,mask:u32)->TriangleHit {
    if PT_AUDIT_PAGE == 2u && any_hit { pt_audit_rays.z++; }
    //%RT_NATIVE_DISPATCH%
    return rt_trace_seeded(ray,any_hit,false,roots,mask);
}
fn rt_trace(ray:Ray,any_hit:bool)->TriangleHit {
    return rt_trace_masked(ray,any_hit,vec4u(0u),RT_END);
}
fn trace_closest(ray: Ray) -> TriangleHit { return rt_trace(ray,false); }
fn trace_any(ray: Ray) -> bool { return rt_trace(ray,true).t > 0.0; }
fn trace_surface(ray: Ray) -> TriangleHit { return trace_closest(ray); }

// Bit 0 is the sun, bits 1..32 are the punctual lights. Wavefront
// resolves these visibility tests in its independent shadow queue.
fn rt_light_occluded(ray:Ray,light:u32,mask:vec2u,precomputed:bool,cut:ptr<function,RtSegmentFrontier>)->bool {
    if precomputed {return (mask[light/32u]&(1u<<(light%32u)))!=0u;}
    var candidates=RT_END;
    if RT_SEGMENT_MASKS && light>0u && (*cut).count>0u {
        candidates=rt_segment_candidates(ray,cut);
        if candidates==0u {return false;}
    }
    return rt_trace_masked(ray,true,(*cut).roots,candidates).t>0.0;
}
fn rt_direct_light(hit:TriangleHit,surface:vec3f)->vec3f {
    return rt_direct_light_visibility(hit,surface,vec2u(0u),false);
}
fn rt_direct_light_visibility(hit: TriangleHit, surface: vec3f, mask:vec2u, precomputed:bool) -> vec3f {
    var result = hit.emissive;
    if (hit.shading_model>=0.25) { return result+hit.custom_diffuse; }
    let n = hit.normal;
    let diffuse = hit.albedo*(1.0-hit.metallic);
    let origin = surface + hit.geometric_normal * 0.001;
    var cut:RtSegmentFrontier;
    if RT_SEGMENT_MASKS && !precomputed && frame.params.w>=1.5 {cut=rt_segment_frontier();}
    if (frame.sun_dir.w > 0.0) {
        let l = normalize(frame.sun_dir.xyz);
        let ndotl = max(dot(n,l),0.0);
        if (ndotl > 0.0 && dot(hit.geometric_normal,l) > 0.0 &&
            !rt_light_occluded(Ray(origin,l,RT_MIN_T,1e30,RT_SHADOW_MASK,hit.cone_width,hit.cone_spread),0u,mask,precomputed,&cut)) {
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
        if (rt_light_occluded(Ray(origin,l,RT_MIN_T,dist,RT_SHADOW_MASK,hit.cone_width,hit.cone_spread),j+1u,mask,precomputed,&cut)) { continue; }
        result += diffuse / PI * ndotl * pl.color.rgb *
            point_light_falloff(dist,r) * spot_factor(pl,l);
    }
    let hemi = mix(vec3f(0.32,0.26,0.20)*0.08,
                   vec3f(0.34,0.46,0.66)*0.12,n.y*0.5+0.5);
    return result + hemi*diffuse;
}
