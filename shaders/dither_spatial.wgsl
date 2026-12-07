// HDR coverage statistics and spatial filtering. Raw paired data is read
// once; no output of these stages is ever used as next-frame history.
#import "common.wgsl"
#import "denoise_common.wgsl"

@group(1) @binding(0) var source: texture_2d<f32>;
@group(1) @binding(1) var pair_data: texture_2d<f32>;
@group(1) @binding(2) var diagnostics: texture_2d<f32>;
@group(1) @binding(3) var front_mask: texture_2d<u32>;
@group(1) @binding(4) var front_depth: texture_depth_2d;
@group(1) @binding(5) var front_normal: texture_2d<f32>;
@group(1) @binding(6) var back_mask: texture_2d<u32>;
@group(1) @binding(7) var back_depth: texture_depth_2d;
@group(1) @binding(8) var stats: texture_2d<f32>;
@group(1) @binding(9) var tile_budget: texture_2d<u32>;
@group(1) @binding(10) var<uniform> config: vec4u; // stride, first, sensitivity bits, normal power bits
@group(1) @binding(11) var actual_mask: texture_2d<u32>;
@group(2) @binding(0) var sparse_output: texture_storage_2d<rgba16float, write>;
@group(2) @binding(1) var<storage, read> active_tiles: array<u32>;

const GUIDE_MASK: u32=0xc1fffffeu;
fn valid_pixel(p: vec2i,dims: vec2i) -> bool {
    return all(p>=vec2i(0)) && all(p<dims);
}
fn uv(p: vec2i,dims: vec2i) -> vec2f {
    return (vec2f(p)+0.5)/vec2f(dims);
}
struct Guide {
    front: u32,
    back: u32,
    alpha: f32,
    depth: f32,
    back_z: f32,
    normal: vec3f,
    world: vec3f,
}
fn load_guide(p: vec2i,dims: vec2i) -> Guide {
    let f=textureLoad(front_mask,p,0).x;
    let d=textureLoad(front_depth,p,0);
    let b=textureLoad(back_mask,p,0).x;
    let a=textureLoad(diagnostics,p,0).w;
    return Guide(f,b,a,d,textureLoad(back_depth,p,0),
        g1_normal(textureLoad(front_normal,p,0)),world_pos(uv(p,dims),d));
}
fn guide_valid(p: vec2i,g: Guide) -> bool {
    if (g.front&MASK_BIT_ALPHA_HASH)==0u || g.alpha>=1.0 || g.depth>=1.0 {return false;}
    let expected=select(g.back,g.front,(g.front&1u)!=0u);
    return (textureLoad(actual_mask,p,0).x&GUIDE_MASK)==(expected&GUIDE_MASK);
}
fn guide_compatible(a: Guide,b: Guide) -> bool {
    if (a.front&GUIDE_MASK)!=(b.front&GUIDE_MASK) ||
       (a.back&GUIDE_MASK)!=(b.back&GUIDE_MASK) ||
       abs(a.alpha-b.alpha)>1.0/31.0+1e-5 || b.depth>=1.0 {return false;}
    if dot(a.normal,b.normal)<0.85 {return false;}
    let plane=abs(dot(b.world-a.world,a.normal));
    if plane>max(0.01,linear_depth(a.depth)*0.005) {return false;}
    if (a.back_z>=1.0)!=(b.back_z>=1.0) {return false;}
    if a.back_z<1.0 && abs(linear_depth(a.back_z)-linear_depth(b.back_z))>max(0.02,linear_depth(a.back_z)*0.03) {return false;}
    return true;
}
struct Moments {
    sum: vec2f,
    sq: vec2f,
    cross: f32,
    count: f32,
}
fn add_pair(m: Moments,s: vec2f) -> Moments {
    return Moments(m.sum+s,m.sq+s*s,m.cross+s.x*s.y,m.count+1.0);
}
fn pair_variance(m: Moments) -> f32 {
    let n=max(m.count,1.0);
    return denoise_pair_variance(m.sum/n,m.sq/n,m.cross/n);
}
@fragment
fn fs_variance(in: VsOut) -> @location(0) vec4f {
    return variance_at(vec2i(in.pos.xy));
}
fn variance_at(p: vec2i) -> vec4f {
    let dims=vec2i(textureDimensions(source));
    let center=load_guide(p,dims);
    if !guide_valid(p,center) {return vec4f(0.0);}
    let diag=textureLoad(diagnostics,p,0);
    let paired=diag.y>0.5;
    var luma=Moments(vec2f(0.0),vec2f(0.0),0.0,0.0);
    var coverage=Moments(vec2f(0.0),vec2f(0.0),0.0,0.0);
    var foreground_sum=0.0;
    var background_sum=0.0;
    var foreground_count=0.0;
    var background_count=0.0;
    for(var y=-1;y<=1;y++){
        for(var x=-1;x<=1;x++){
            let q=p+vec2i(x,y);
            if !valid_pixel(q,dims) {continue;}
            let g=load_guide(q,dims);
            if !guide_valid(q,g) || !guide_compatible(center,g) {continue;}
            let d=textureLoad(diagnostics,q,0);
            if paired!=(d.y>0.5) {continue;}
            let s=textureLoad(pair_data,q,0);
            luma=add_pair(luma,s.xy);
            coverage=add_pair(coverage,s.zw);
            let weights=vec2f(1.0,select(0.0,1.0,paired));
            foreground_sum+=dot(s.xy,s.zw*weights);
            background_sum+=dot(s.xy,(vec2f(1.0)-s.zw)*weights);
            foreground_count+=dot(s.zw,weights);
            background_count+=dot(vec2f(1.0)-s.zw,weights);
        }
    }
    let n=max(luma.count,1.0);
    // Covariance from aligned, geometry-compatible raw pairs. For holes
    // with invalid history use only the current-frame spatial variance.
    let mean=luma.sum/n;
    let single=denoise_variance(mean.x,luma.sq.x/n);
    let measured=select(single,pair_variance(luma),paired);
    let has_contrast=foreground_count>0.0 && background_count>0.0;
    let contrast=foreground_sum/max(1.0,foreground_count)-background_sum/max(1.0,background_count);
    let alpha=center.alpha;
    var coverage_noise=denoise_coverage_variance(alpha,false);
    if paired {
        let c=coverage.sum/n;
        let empirical=pair_variance(coverage);
        let covariance=coverage.cross/n-c.x*c.y;
        let balanced=abs(alpha-0.5)<=0.5/31.0+1e-5 &&
            abs(c.x+c.y-1.0)<1e-5 && empirical<1e-5;
        let antithetic=coverage.count>=4.0 && (covariance<0.0 || balanced);
        coverage_noise=select(max(empirical,alpha*(1.0-alpha)*0.5),
            max(empirical,select(denoise_coverage_variance(alpha,true),0.0,balanced)),antithetic);
    }
    // Separate geometry/lighting variation from binary coverage noise.
    // The local contrast model avoids blurring an exactly complementary
    // 50% pair solely because the two original colors differ.
    let estimate=select(measured,coverage_noise*contrast*contrast,has_contrast);
    let variance=clamp(estimate,0.0,65504.0);
    let level=max(abs(denoise_luma(textureLoad(source,p,0).rgb)),0.05);
    let normalized=clamp(variance/(level*level),0.0,1.0);
    return vec4f(variance,coverage_noise,normalized,select(1.0,2.0,paired));
}
fn filter_sample(p: vec2i) -> vec4f {
    let s=textureLoad(source,p,0);
    return vec4f(s.rgb,select(s.a,textureLoad(stats,p,0).x,config.y!=0u));
}
@fragment
fn fs_atrous(in: VsOut) -> @location(0) vec4f {
    return filter_hdr(vec2i(in.pos.xy), false);
}
fn filter_hdr(p: vec2i, compacted: bool) -> vec4f {
    let dims=vec2i(textureDimensions(source));
    let center=filter_sample(p);
    let g=load_guide(p,dims);
    if !guide_valid(p,g) {return center;}
    let tile=p/8;
    let stride=i32(config.x&255u);
    let adaptive=(config.x&256u)!=0u;
    // Include the support halo, as in the scalar VGSF classifier.
    let halo=(2*stride+7)/8;
    let td=vec2i(textureDimensions(tile_budget));
    var filter_needed=!adaptive || compacted;
    if adaptive && !compacted {
    for(var y=-halo;y<=halo;y++){
        for(var x=-halo;x<=halo;x++){
            let q=tile+vec2i(x,y);
            if valid_pixel(q,td) && (1u<<textureLoad(tile_budget,q,0).x)>u32(stride) {filter_needed=true;break;}
        }
        if filter_needed {break;}
    }
    }
    let level=max(abs(denoise_luma(center.rgb)),0.05);
    if adaptive && (!filter_needed || denoise_budget(center.a/(level*level))==0u) {return center;}
    var total=36.0;
    var rgb=center.rgb*total;
    var variance=center.a*total*total;
    let sensitivity=bitcast<f32>(config.z);
    let power=bitcast<f32>(config.w);
    for(var y=-2;y<=2;y++){
        for(var x=-2;x<=2;x++){
            if x==0 && y==0 {continue;}
            let q=p+vec2i(x,y)*stride;
            if !valid_pixel(q,dims) {continue;}
            let other=load_guide(q,dims);
            if !guide_valid(q,other) || !guide_compatible(g,other) {continue;}
            let s=filter_sample(q);
            let noise=max(center.a+s.a,0.0);
            let delta=denoise_luma(center.rgb-s.rgb);
            let w=denoise_kernel(x,y)*denoise_normal_weight(dot(g.normal,other.normal),power)*
                denoise_signal_weight(delta,noise,sensitivity,0.015*level);
            rgb+=s.rgb*w;
            variance+=s.a*w*w;
            total+=w;
        }
    }
    return vec4f(rgb/total,clamp(variance/(total*total),0.0,65504.0));
}
@fragment
fn fs_output(in: VsOut) -> @location(0) vec4f {
    return vec4f(textureLoad(source,vec2i(in.pos.xy),0).rgb,1.0);
}

// Scalar coverage resolve is independent of luminance contrast. Its variance
// and tile budgets remain useful even if foreground and background colors match.
@fragment
fn fs_coverage_seed(in:VsOut)->@location(0) vec4f {
    return coverage_seed_at(vec2i(in.pos.xy));
}
fn coverage_seed_at(p: vec2i) -> vec4f {
    let dims=vec2i(textureDimensions(source));
    let g=load_guide(p,dims);
    let diag=textureLoad(diagnostics,p,0);
    let s=textureLoad(pair_data,p,0);
    let valid=guide_valid(p,g);
    let value=select(s.z,0.5*(s.z+s.w),diag.y>0.5);
    let count=select(1.0,2.0,diag.y>0.5);
    return vec4f(select(g.alpha,value,valid),s.z,select(0.0,textureLoad(stats,p,0).y,valid),select(0.0,count,valid));
}
@fragment
fn fs_coverage_atrous(in:VsOut)->@location(0) vec4f {
    return filter_coverage(vec2i(in.pos.xy));
}
fn filter_coverage(p: vec2i) -> vec4f {
    let dims=vec2i(textureDimensions(source));
    let center=textureLoad(source,p,0);
    let g=load_guide(p,dims);
    if center.w<=0.0 || !guide_valid(p,g){return center;}
    let stride=i32(config.x&255u);
    let adaptive=(config.x&256u)!=0u;
    if adaptive && ((1u<<textureLoad(tile_budget,p/8,0).x)<=u32(stride) || denoise_budget(center.z)==0u){return center;}
    var total=36.0;
    var value=center.x*total;
    var variance=center.z*total*total;
    for(var y=-2;y<=2;y++){
        for(var x=-2;x<=2;x++){
            if x==0&&y==0{continue;}
            let q=p+vec2i(x,y)*stride;
            if !valid_pixel(q,dims){continue;}
            let s=textureLoad(source,q,0);
            let other=load_guide(q,dims);
            if s.w<=0.0 || !guide_valid(q,other) || !guide_compatible(g,other){continue;}
            let w=denoise_kernel(x,y)*denoise_normal_weight(dot(g.normal,other.normal),bitcast<f32>(config.w))*
                denoise_signal_weight(center.x-s.x,center.z+s.z,bitcast<f32>(config.z),0.015);
            total+=w;value+=s.x*w;variance+=s.z*w*w;
        }
    }
    return vec4f(clamp(value/total,0.0,1.0),center.y,clamp(variance/(total*total),0.0,0.25),center.w);
}

 // The shared ShadowTiles list has a four-word header and four words per
 // active tile. The indirect grid is at most 256 groups wide.
fn sparse_pixel(group: vec3u, local: vec3u) -> vec2i {
    let index=group.x+256u*group.y;
    if index>=active_tiles[0] {return vec2i(-1);}
    let offset=4u+4u*index;
    return vec2i(vec2u(active_tiles[offset],active_tiles[offset+1u])*8u+local.xy);
}
@compute @workgroup_size(8,8)
fn cs_hdr_sparse(@builtin(workgroup_id) group: vec3u, @builtin(local_invocation_id) local: vec3u) {
    let p=sparse_pixel(group,local);
    if valid_pixel(p,vec2i(textureDimensions(source))) {
        textureStore(sparse_output,p,filter_hdr(p,true));
    }
}
@compute @workgroup_size(8,8)
fn cs_coverage_sparse(@builtin(workgroup_id) group: vec3u, @builtin(local_invocation_id) local: vec3u) {
    let p=sparse_pixel(group,local);
    if valid_pixel(p,vec2i(textureDimensions(source))) {
        textureStore(sparse_output,p,filter_coverage(p));
    }
}

 // Full-grid compute variant shares the adaptive filter with the fragment reference.
@compute @workgroup_size(8,8)
fn cs_hdr_dense(@builtin(global_invocation_id) id: vec3u) {
    let p=vec2i(id.xy);
    if valid_pixel(p,vec2i(textureDimensions(source))) {
        textureStore(sparse_output,p,filter_hdr(p,false));
    }
}
@compute @workgroup_size(8,8)
fn cs_coverage_dense(@builtin(global_invocation_id) id: vec3u) {
    let p=vec2i(id.xy);
    if valid_pixel(p,vec2i(textureDimensions(source))) {
        textureStore(sparse_output,p,filter_coverage(p));
    }
}

@compute @workgroup_size(8,8)
fn cs_variance(@builtin(global_invocation_id) id: vec3u) {
    let p=vec2i(id.xy);
    if valid_pixel(p,vec2i(textureDimensions(source))) {
        textureStore(sparse_output,p,variance_at(p));
    }
}
@compute @workgroup_size(8,8)
fn cs_coverage_seed(@builtin(global_invocation_id) id: vec3u) {
    let p=vec2i(id.xy);
    if valid_pixel(p,vec2i(textureDimensions(source))) {
        textureStore(sparse_output,p,coverage_seed_at(p));
    }
}
@compute @workgroup_size(8,8)
fn cs_copy(@builtin(global_invocation_id) id: vec3u) {
    let p=vec2i(id.xy);
    if valid_pixel(p,vec2i(textureDimensions(source))) {
        textureStore(sparse_output,p,textureLoad(source,p,0));
    }
}
