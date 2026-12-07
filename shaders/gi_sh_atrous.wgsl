// Adaptive signed SH filter. All coefficients share a weight, preserving
// directionality, and temporal sample-count/confidence stay at the center.
#import "common.wgsl"
#import "gi_sh_mrt.wgsl"
#import "denoise_common.wgsl"
@group(1) @binding(0) var band0:texture_2d<f32>;
@group(1) @binding(1) var band_y:texture_2d<f32>;
@group(1) @binding(2) var band_z:texture_2d<f32>;
@group(1) @binding(3) var band_x:texture_2d<f32>;
@group(1) @binding(4) var geometry:texture_2d<u32>;
@group(1) @binding(5) var<uniform> config:vec4u;
@group(1) @binding(6) var budget_out:texture_storage_2d<r32uint,write>;
@group(1) @binding(7) var budgets:texture_2d<u32>;
fn inside(p:vec2i,dims:vec2i)->bool{return all(p>=vec2i(0))&&all(p<dims);}
fn sh_load(p:vec2i)->GiShMrt{return GiShMrt(textureLoad(band0,p,0),textureLoad(band_y,p,0),textureLoad(band_z,p,0),textureLoad(band_x,p,0));}
fn compatible(a:vec4u,b:vec4u)->bool{
    if a.w==0u || b.w==0u || a.z!=b.z{return false;}
    let z=bitcast<f32>(a.x);
    let nz=bitcast<f32>(b.x);
    return z>0.0 && nz>0.0 && abs(z-nz)<max(0.06,0.04*z) &&
        dot(oct_decode(unpack2x16unorm(a.y)),oct_decode(unpack2x16unorm(b.y)))>0.85;
}
fn sh_signal(s:GiShMrt)->vec4f {
    // Use the luminance of every signed band; L00-only variance would miss
    // unstable lighting directions with constant energy.
    return vec4f(denoise_luma(s.l00.rgb),denoise_luma(s.l1_y.rgb),denoise_luma(s.l1_z.rgb),denoise_luma(s.l1_x.rgb));
}
fn sh_noise(p:vec2i,dims:vec2i,g:vec4u,s:GiShMrt)->f32{
    let c=sh_signal(s);
    var sum=c;
    var square=c*c;
    var count=1.0;
    for(var y=-1;y<=1;y++){
        for(var x=-1;x<=1;x++){
            if x==0&&y==0{continue;}
            let q=p+vec2i(x,y);
            if !inside(q,dims)||!compatible(g,textureLoad(geometry,q,0)){continue;}
            let tap=sh_load(q);
            if !gi_sh_valid(tap){continue;}
            let v=sh_signal(tap);
            sum+=v;square+=v*v;count+=1.0;
        }
    }
    let mean=sum/count;
    let v=max(square/count-mean*mean,vec4f(0.0));
    return max(max(v.x,v.y),max(v.z,v.w));
}
fn normalized_noise(s:GiShMrt,v:f32)->f32{
    let level=max(length(s.l00.rgb)*0.57735027,0.05);
    return v/(level*level);
}
var<workgroup> max_budget:atomic<u32>;
@compute @workgroup_size(8,8)
fn cs_sh_classify(@builtin(global_invocation_id) gid:vec3u,@builtin(workgroup_id) tile:vec3u,@builtin(local_invocation_index) lane:u32){
    if lane==0u{atomicStore(&max_budget,0u);}
    workgroupBarrier();
    let dims=vec2i(textureDimensions(band0));
    let p=vec2i(gid.xy);
    if inside(p,dims){
        let s=sh_load(p);
        let g=textureLoad(geometry,p,0);
        if g.w!=0u && gi_sh_valid(s){
            atomicMax(&max_budget,denoise_budget(normalized_noise(s,sh_noise(p,dims,g,s))));
        }
    }
    workgroupBarrier();
    if lane==0u{textureStore(budget_out,vec2i(tile.xy),vec4u(atomicLoad(&max_budget)));}
}
@fragment
fn fs_sh_atrous(in:VsOut)->GiShMrt{
    let p=vec2i(in.pos.xy);
    let dims=vec2i(textureDimensions(band0));
    let c=sh_load(p);
    let g=textureLoad(geometry,p,0);
    if g.w==0u || !gi_sh_valid(c){return c;}
    let stride=i32(config.x&255u);
    let adaptive=(config.x&256u)!=0u;
    let variance=sh_noise(p,dims,g,c);
    if adaptive && ((1u<<textureLoad(budgets,p/8,0).x)<=u32(stride) || denoise_budget(normalized_noise(c,variance))==0u){return c;}
    let n=oct_decode(unpack2x16unorm(g.y));
    let z=bitcast<f32>(g.x);
    let signal=sh_signal(c);
    let level=max(abs(signal.x),0.05);
    var total=36.0;
    var sum=gi_sh_unpack(c);
    for(var i=0u;i<4u;i++){sum.coeff[i]*=total;}
    for(var y=-2;y<=2;y++){
        for(var x=-2;x<=2;x++){
            if x==0&&y==0{continue;}
            let q=p+vec2i(x,y)*stride;
            if !inside(q,dims){continue;}
            let other=textureLoad(geometry,q,0);
            if !compatible(g,other){continue;}
            let s=sh_load(q);
            if !gi_sh_valid(s){continue;}
            let nn=oct_decode(unpack2x16unorm(other.y));
            let depth_delta=abs(z-bitcast<f32>(other.x))/max(0.06,0.04*z);
            let d=length(signal-sh_signal(s))*0.5;
            let w=denoise_kernel(x,y)*denoise_normal_weight(dot(n,nn),bitcast<f32>(config.w))*
                denoise_signal_weight(d,2.0*variance,bitcast<f32>(config.z),0.015*level)*
                (1.0-depth_delta)*(1.0-depth_delta);
            let value=gi_sh_unpack(s);
            for(var i=0u;i<4u;i++){sum.coeff[i]+=value.coeff[i]*w;}
            total+=w;
        }
    }
    for(var i=0u;i<4u;i++){sum.coeff[i]/=total;}
    return gi_sh_pack(sum,c.l00.a,c.l1_y.a);
}
