// Filter the froxel scattering/extinction field, not the composited scene.
// XY kernels stay within one depth slice, preserving the ray integral.
#import "denoise_common.wgsl"
@group(0) @binding(0) var source: texture_3d<f32>;
@group(0) @binding(1) var variance_in: texture_3d<f32>;
@group(0) @binding(2) var filtered: texture_storage_3d<rgba16float,write>;
@group(0) @binding(3) var variance_out: texture_storage_3d<rgba16float,write>;
@group(0) @binding(4) var<uniform> config: vec4u; // stride, adaptive, sensitivity, unused
@group(0) @binding(5) var budget_out: texture_storage_3d<r32uint,write>;
@group(0) @binding(6) var budget_in: texture_3d<u32>;
fn inside(p:vec3i,dims:vec3i)->bool{return all(p>=vec3i(0))&&all(p<dims);}
fn scale(s:vec4f)->vec2f{return max(vec2f(length(s.rgb)*0.57735027,abs(s.a)),vec2f(0.001));}
fn compatible(a:vec4f,b:vec4f)->bool{
    // Do not leak light or density across an empty/nonempty volume boundary.
    if (a.a<=1e-5)!=(b.a<=1e-5){return false;}
    return abs(a.a-b.a)<=max(0.001,0.5*max(a.a,b.a));
}
@compute @workgroup_size(4,4,4)
fn cs_fog_stats(@builtin(global_invocation_id) gid:vec3u){
    let p=vec3i(gid);
    let dims=vec3i(textureDimensions(source));
    if !inside(p,dims){return;}
    let c=textureLoad(source,p,0);
    var sum=c;
    var square=c*c;
    var n=1.0;
    for(var y=-1;y<=1;y++){
        for(var x=-1;x<=1;x++){
            if x==0&&y==0{continue;}
            let q=p+vec3i(x,y,0);
            if !inside(q,dims){continue;}
            let s=textureLoad(source,q,0);
            if !compatible(c,s){continue;}
            sum+=s;square+=s*s;n+=1.0;
        }
    }
    let mean=sum/n;
    let v=max(square/n-mean*mean,vec4f(0.0));
    let variance=vec2f(max(max(v.x,v.y),v.z),v.w);
    textureStore(variance_out,p,vec4f(clamp(variance,vec2f(0.0),vec2f(65504.0)),0.0,0.0));
}
var<workgroup> max_budget:atomic<u32>;
fn noise_budget(s:vec4f,v:vec2f)->u32{
    let l=scale(s);
    let normalized=v/(l*l);
    return denoise_budget(max(normalized.x,normalized.y));
}
@compute @workgroup_size(4,4,4)
fn cs_fog_classify(@builtin(global_invocation_id) gid:vec3u,
                   @builtin(workgroup_id) tile:vec3u,
                   @builtin(local_invocation_index) lane:u32){
    if lane==0u{atomicStore(&max_budget,0u);}
    workgroupBarrier();
    if all(gid<textureDimensions(source)){
        let p=vec3i(gid);
        atomicMax(&max_budget,noise_budget(textureLoad(source,p,0),textureLoad(variance_in,p,0).xy));
    }
    workgroupBarrier();
    if lane==0u{textureStore(budget_out,vec3i(tile),vec4u(atomicLoad(&max_budget)));}
}
@compute @workgroup_size(4,4,4)
fn cs_fog_filter(@builtin(global_invocation_id) gid:vec3u){
    let p=vec3i(gid);
    let dims=vec3i(textureDimensions(source));
    if !inside(p,dims){return;}
    let c=textureLoad(source,p,0);
    let v=textureLoad(variance_in,p,0).xy;
    if config.y!=0u && ((1u<<textureLoad(budget_in,p/4,0).x)<=config.x || noise_budget(c,v)==0u){
        textureStore(filtered,p,c);textureStore(variance_out,p,vec4f(v,0.0,0.0));return;
    }
    let l=scale(c);
    var total=36.0;
    var sum=c*total;
    var variance=v*total*total;
    for(var y=-2;y<=2;y++){
        for(var x=-2;x<=2;x++){
            if x==0&&y==0{continue;}
            let q=p+vec3i(x,y,0)*i32(config.x);
            if !inside(q,dims){continue;}
            let s=textureLoad(source,q,0);
            if !compatible(c,s){continue;}
            let nv=textureLoad(variance_in,q,0).xy;
            let sensitivity=bitcast<f32>(config.z);
            let w=denoise_kernel(x,y)*
                denoise_signal_weight(length(c.rgb-s.rgb)*0.57735027,v.x+nv.x,sensitivity,0.015*l.x)*
                denoise_signal_weight(c.a-s.a,v.y+nv.y,sensitivity,0.015*l.y);
            total+=w;sum+=s*w;variance+=nv*w*w;
        }
    }
    textureStore(filtered,p,max(sum/total,vec4f(0.0)));
    textureStore(variance_out,p,vec4f(clamp(variance/(total*total),vec2f(0.0),vec2f(65504.0)),0.0,0.0));
}
