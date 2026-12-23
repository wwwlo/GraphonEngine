// One lane per GI texel, with chroma shared by each 2x2 quad. Incomplete
// quads still join the (uniform) workgroup barrier; no atomics are needed.
#import "common.wgsl"
@group(1) @binding(0) var fresh: texture_2d<f32>;
@group(1) @binding(1) var depth_tex: texture_depth_2d;
@group(1) @binding(2) var normal_tex: texture_2d<f32>;
@group(1) @binding(3) var mask_tex: texture_2d<u32>;
@group(1) @binding(4) var velocity_tex: texture_2d<f32>;
@group(1) @binding(5) var ys: texture_2d<u32>;
@group(1) @binding(6) var guides: texture_2d<u32>;
@group(1) @binding(7) var cs: texture_2d<u32>;
@group(1) @binding(8) var y_out: texture_storage_2d<r32uint,write>;
@group(1) @binding(9) var guide_out: texture_storage_2d<rg32uint,write>;
@group(1) @binding(10) var c_out: texture_storage_2d<rg32uint,write>;

fn to_ycocg(rgb: vec3f) -> vec3f {
    let mid = 0.5 * (rgb.r + rgb.b);
    return vec3f(0.5*(mid+rgb.g), 0.5*(rgb.r-rgb.b), 0.5*(rgb.g-mid));
}

fn to_rgb(y: f32, c: vec2f) -> vec3f {
    let t = y - c.y;
    return max(vec3f(t+c.x, y+c.y, t-c.x), vec3f(0));
}

// rg32uint guide uses exactly the depth, normal and mask contract of SSRTGI RGB.
fn guide_z(g: vec2u) -> f32 { return unpack2x16float(g.x & 65535u).x; }
fn guide_n(g: vec2u) -> vec3f { return oct_decode(unpack4x8unorm(g.x >> 16u).xy); }
fn compatible(a: vec2u, b: vec2u, reference_z: f32) -> bool {
    if a.y != b.y || b.x == 0u || a.x == 0u {return false;}
    let z = guide_z(b);
    if abs(z-reference_z) > max(0.04,reference_z*0.025) {return false;}
    return (a.x>>16u)==(b.x>>16u) || dot(guide_n(a),guide_n(b)) >= 0.90;
}

const EDGE_BIT: u32 = 0x80000000u;
// At a minority surface or an occlusion boundary a single block chroma
// cannot represent both materials. Reuse the positive count's sign bit and
// 15 payload bits for 5+5 normalized local chroma and 5-bit confidence.
fn pack_edge(y: f32, ratio: vec2f, mass: f32) -> u32 {
    let co = u32(round(clamp(ratio.x * 0.25 + 0.5, 0.0, 1.0)*30.0));
    let cg = u32(round(clamp(ratio.y * 0.5 + 0.5, 0.0, 1.0)*30.0));
    return EDGE_BIT | ((u32(clamp(round(mass),1.0,32.0))-1u) << 26u) | (cg << 21u) | (co << 16u) | (pack2x16float(vec2f(y,0)) & 65535u);
}
fn edge_ratio(word: u32) -> vec2f {
    return vec2f(f32((word>>16u)&31u)/15.0-1.0, f32((word>>21u)&31u)/15.0-1.0)*vec2f(2,1);
}
fn luminance_and_mass(word: u32) -> vec2f {
    let pair=unpack2x16float(word & ~EDGE_BIT);
    return vec2f(pair.x,select(pair.y,1.0+f32((word>>26u)&31u),(word & EDGE_BIT)!=0u));
}
fn offset_of(i:u32) -> vec2i {return vec2i(i32(i&1u),i32(i>>1u));}
fn block_anchor(b: vec2i, v: vec2u) -> vec2i { return b*2 + offset_of(v.y >> 30u); }
fn block_mass(v:vec2u)->f32 {return f32((v.y>>16u)&63u);}
fn block_y(v:vec2u)->f32 {return unpack2x16float(v.y&65535u).x;}
fn block_ratio(v:vec2u)->vec2f {return unpack2x16float(v.x)/max(block_y(v),1.e-8);}

struct Sample {
    signal: vec3f,
    guide: vec2u,
    prev: vec2f,
    expected_z: f32,
    cap: f32,
}
fn sample_at(p: vec2i, dims: vec2i) -> Sample {
    var s: Sample;
    if any(p>=dims) {return s;}
    let f=textureLoad(fresh,p,0);
    if f.w != 1.0 || !all(abs(f.rgb)<=vec3f(65504.0)) {return s;}
    let full=vec2i(textureDimensions(depth_tex));
    let px=min(vec2i((vec2f(p)+0.5)*vec2f(full)/vec2f(dims)),full-1);
    let d=textureLoad(depth_tex,px,0);
    let z=linear_depth(d);
    let n=g1_normal_world(textureLoad(normal_tex,px,0));
    if !(d<1.0 && z>0.0 && z<=65504.0 && all(abs(n)<=vec3f(1.01))) {return s;}
    s.signal=to_ycocg(f.rgb);
    s.guide=vec2u((pack2x16float(vec2f(z,0)) & 65535u) | (pack4x8unorm(vec4f(oct_encode(n),0,0))<<16u),textureLoad(mask_tex,px,0).x);
    if frame.gi_accum.x<0.5 || frame.gi_accum.y>0.5 {return s;}
    let delta=textureLoad(velocity_tex,px,0).xy*vec2f(0.5,-0.5)*vec2f(dims);
    // Renderer marks identical current/previous view-projection. Still test
    // per-receiver velocity: moving geometry must never enter this path.
    if frame.ssrtgi_filter.z>2.5 && all(abs(delta)<vec2f(0.00001)) {
        s.prev=vec2f(p);s.expected_z=z;s.cap=32.0;return s;
    }
    let prev=vec2f(p)-delta;
    if !(all(prev>=vec2f(-0.5)) && all(prev<vec2f(dims)-0.5)) {return s;}
    let uv=(vec2f(px)+0.5)/vec2f(full);
    let world=frame.inv_view_proj*vec4f(uv*vec2f(2,-2)+vec2f(-1,1),d,1.0);
    let last=frame.prev_view_proj*world;
    if !(world.w>0 && last.w>0) {return s;}
    if (s.guide.y & (MASK_BIT_FORWARD|MASK_BIT_ALPHA_HASH))!=0u {
        let camera_prev=last.xy/last.w*vec2f(0.5,-0.5)+0.5;
        if length(delta-(uv-camera_prev)*vec2f(dims))>0.5 {return s;}
    }
    let prev_z=last.z/last.w;
    if !(prev_z>=0 && prev_z<1) {return s;}
    s.prev=prev;
    s.expected_z=linear_depth(prev_z);
    s.cap=mix(32.0,12.0,clamp(length(delta),0,1));
    return s;
}
struct LumaHistory { ym:vec2f, edge_hue:vec2f, edge_mass:f32, }
fn accumulate_y(s: Sample, dims: vec2i, edge:bool) -> LumaHistory {
    let current_hue=s.signal.yz/max(s.signal.x,1.e-8);
    let result=LumaHistory(vec2f(s.signal.x,1),current_hue,1);
    if s.cap==0 {return result;}
    if s.cap==32.0 && all(fract(s.prev)==vec2f(0)) {
        let q=vec2i(s.prev);
        if !compatible(s.guide,textureLoad(guides,q,0).xy,s.expected_z) {return result;}
        let word=textureLoad(ys,q,0).x;
        let old=luminance_and_mass(word);
        if old.y<1.0 {return result;}
        let mass=min(32.0,old.y+1.0);
        let y=mix(old.x,s.signal.x,1.0/mass);
        var h=LumaHistory(vec2f(y,mass),current_hue,1.0);
        if edge && (word & EDGE_BIT)!=0u {
            // Average signed radiance rather than the ratio of each noisy ray.
            h.edge_mass=mass;
            h.edge_hue=mix(edge_ratio(word)*old.x,s.signal.yz,1.0/mass)/max(y,1.e-8);
        }
        return h;
    }
    let base=vec2i(floor(s.prev));
    let frac=fract(s.prev);
    var edge_sum=vec2f(0);var edge_weight=0.0;var edge_count=0.0;
    var taps=vec2f(0);
    var total=0.0;
    for(var i=0u;i<4u;i++) {
        let off=offset_of(i);let q=base+off;
        let b=select(1-frac,frac,off==vec2i(1));let weight=b.x*b.y;
        if weight<=0 || any(q<vec2i(0)) || any(q>=dims) {continue;}
        let g=textureLoad(guides,q,0).xy;
        if !compatible(s.guide,g,s.expected_z) {continue;}
        let word=textureLoad(ys,q,0).x;
        let h=luminance_and_mass(word);
        if !(h.y>=1 && h.y<=32 && abs(h.x)<=65504) {continue;}
        taps+=h*weight;total+=weight;
        if edge && (word & EDGE_BIT)!=0u {
            edge_sum+=edge_ratio(word)*h.x*weight;
            edge_weight+=weight;edge_count+=h.y*weight;
        }
    }
    if total<0.25 {return result;}
    let mass=min(1+taps.y,s.cap);
    var h=LumaHistory(vec2f(mix(taps.x/total,s.signal.x,1.0/mass),mass),current_hue,1);
    if edge_weight>=0.25 {
        h.edge_mass=min(s.cap,edge_count+1.0);
        h.edge_hue=mix(edge_sum/edge_weight,s.signal.yz,1.0/h.edge_mass)/max(h.ym.x,1.e-8);
    }
    return h;
}
fn accumulate_c(s:Sample, fresh_c:vec3f)->vec4f {
    let result=vec4f(fresh_c,1);
    if s.cap==0 {return result;}
    // Previous chroma is addressed on its own lattice. Its representative
    // must pass the same ID/depth/normal test as the reprojected luminance.
    let block=vec2i(floor((s.prev+0.5)*0.5));
    let h=textureLoad(cs,block,0).xy;
    if block_mass(h)<1 {return result;}
    if !compatible(s.guide,textureLoad(guides,block_anchor(block,h),0).xy,s.expected_z) {return result;}
    let mass=min(s.cap,block_mass(h)+1);
    let old=vec3f(block_y(h),unpack2x16float(h.x));
    return vec4f(mix(old,fresh_c,1.0/mass),mass);
}
// Only signal and surface guide are exchanged, never the reprojected state.
struct SharedSample { signal:vec3f, guide:vec2u, }
var<workgroup> quad_data:array<SharedSample,64>;
fn member(origin:u32,i:u32)->SharedSample {return quad_data[origin+(i&1u)+(i>>1u)*8u];}
@compute @workgroup_size(8,8,1)
fn cs_temporal(@builtin(global_invocation_id) id: vec3u,@builtin(local_invocation_id) local:vec3u) {
    let p=vec2i(id.xy);let dims=vec2i(textureDimensions(fresh));
    let lane=local.y*8u+local.x;
    let origin=(local.y & ~1u)*8u+(local.x & ~1u);
    let own=(local.y&1u)*2u+(local.x&1u);
    let s=sample_at(p,dims);
    quad_data[lane]=SharedSample(s.signal,s.guide);
    workgroupBarrier();
    if any(p>=dims) {return;}
    var anchor=0u;
    while anchor<3u && member(origin,anchor).guide.x==0u {anchor++;}
    let a=member(origin,anchor);
    // Geometry, not the hue of a single Monte Carlo ray, defines a surface.
    // In particular a red bounce on a white wall is not a new material.
    let use_block=own==anchor || compatible(s.guide,a.guide,guide_z(s.guide));
    var word=0u;
    if s.guide.x!=0u {
        let h=accumulate_y(s,dims,!use_block);
        if use_block {word=pack2x16float(h.ym);} else {word=pack_edge(h.ym.x,h.edge_hue,h.edge_mass);}
    }
    textureStore(y_out,p,vec4u(word,0,0,0));
    textureStore(guide_out,p,vec4u(s.guide,0,0));
    if a.guide.x==0u {
        if own==0u {textureStore(c_out,p/2,vec4u(0));}
        return;
    }
    if own!=anchor {return;}
    var packed=vec2u(0);
    if s.guide.x!=0u {
        var sum=s.signal;var count=1.0;
        for(var i=0u;i<4u;i++) {
            let other=member(origin,i);
            if i!=own && compatible(other.guide,s.guide,guide_z(other.guide)) {
                sum+=other.signal;count+=1.0;
            }
        }
        let v=accumulate_c(s,sum/count);
        packed=vec2u(pack2x16float(v.yz),(pack2x16float(vec2f(v.x,0)) & 65535u) | (u32(round(v.w))<<16u) | (anchor<<30u));
    }
    textureStore(c_out,p/2,vec4u(packed,0,0));
}
@fragment
fn fs_decode(in: VsOut)->@location(0) vec4f {
    let p=vec2i(in.pos.xy);let word=textureLoad(ys,p,0).x;
    let v=luminance_and_mass(word);
    if v.y<=0 {return vec4f(0);}
    var ratio:vec2f;
    if (word & EDGE_BIT)!=0u {ratio=edge_ratio(word);}
    else {ratio=block_ratio(textureLoad(cs,p/2,0).xy);}
    // All non-escape texels were validated against this cell's anchor.
    // Let the existing final guided upsampler smooth between cells once.
    return vec4f(to_rgb(v.x,ratio*v.x),select(v.y,1.0,frame.gi_accum.y>0.5));
}
