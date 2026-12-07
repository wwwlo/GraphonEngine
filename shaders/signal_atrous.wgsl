// Shared screen-space scalar/RGB adapter. Alpha of transient samples is
// the residual variance; original alpha metadata is restored on output.
#import "common.wgsl"
#import "denoise_common.wgsl"

@group(1) @binding(0) var source: texture_2d<f32>;
@group(1) @binding(1) var depth_tex: texture_depth_2d;
@group(1) @binding(2) var normal_tex: texture_2d<f32>;
@group(1) @binding(3) var mask_tex: texture_2d<u32>;
@group(1) @binding(4) var albedo_tex: texture_2d<f32>;
@group(1) @binding(5) var<uniform> config: vec4u; // stride, mode (0 AO,1 GI,2 SSR), sensitivity, normal power
@group(1) @binding(6) var output: texture_storage_2d<rgba16float,write>;
@group(1) @binding(7) var budget_out: texture_storage_2d<r32uint,write>;
@group(1) @binding(8) var budget_tex: texture_2d<u32>;
@group(1) @binding(9) var ao_output: texture_storage_2d<rgba8unorm,write>;
@group(1) @binding(10) var metadata: texture_2d<f32>;
@group(1) @binding(11) var base_color: texture_2d<f32>;

fn signal_inside(p:vec2i,dims:vec2i)->bool {
    return all(p>=vec2i(0)) && all(p<dims);
}
struct Surface {
    depth:f32,
    normal:vec3f,
    world:vec3f,
    id:u32,
    rough:f32,
}
fn surface(p:vec2i,dims:vec2i)->Surface {
    let full=vec2i(textureDimensions(depth_tex));
    let r=min(vec2i((vec2f(p)+0.5)*vec2f(full)/vec2f(dims)),full-1);
    let z=textureLoad(depth_tex,r,0);
    let n=textureLoad(normal_tex,r,0);
    return Surface(z,g1_normal_world(n),world_pos((vec2f(r)+0.5)/vec2f(full),z),
        textureLoad(mask_tex,r,0).x&0x01fffffeu,g1_rough(textureLoad(albedo_tex,r,0),n));
}
fn usable(g:Surface)->bool {
    return g.depth>=0.0 && g.depth<1.0 && (config.y!=2u || g.rough>=0.2);
}
fn compatible(a:Surface,b:Surface)->bool {
    if !usable(b) || a.id!=b.id || dot(a.normal,b.normal)<0.85 {return false;}
    let d=b.world-a.world;
    if max(abs(dot(d,a.normal)),abs(dot(d,b.normal)))>max(0.01,linear_depth(a.depth)*0.0075) {return false;}
    return config.y!=2u || abs(a.rough-b.rough)<0.12;
}
fn signal_level(rgb:vec3f)->f32 {
    if config.y==0u {return 1.0;}
    return max(length(rgb)*0.57735027,0.05);
}
fn scalar_variance(mean:vec3f,second:vec3f)->f32 {
    let v=max(second-mean*mean,vec3f(0.0));
    // Chroma variance must not disappear on equal-luminance samples.
    return max(max(v.x,v.y),v.z);
}
@compute @workgroup_size(8,8)
fn cs_signal_stats(@builtin(global_invocation_id) gid:vec3u) {
    let dims=vec2i(textureDimensions(source));
    let p=vec2i(gid.xy);
    if !signal_inside(p,dims) {return;}
    let c=textureLoad(source,p,0).rgb;
    let g=surface(p,dims);
    var variance=0.0;
    if usable(g) {
        var sum=c;
        var square=c*c;
        var count=1.0;
        for(var y=-1;y<=1;y++){
            for(var x=-1;x<=1;x++){
                if x==0 && y==0 {continue;}
                let q=p+vec2i(x,y);
                if !signal_inside(q,dims) || !compatible(g,surface(q,dims)) {continue;}
                let s=textureLoad(source,q,0).rgb;
                sum+=s; square+=s*s; count+=1.0;
            }
        }
        variance=scalar_variance(sum/count,square/count);
    }
    textureStore(output,p,vec4f(c,clamp(variance,0.0,65504.0)));
}
var<workgroup> max_budget:atomic<u32>;
@compute @workgroup_size(8,8)
fn cs_signal_classify(@builtin(global_invocation_id) gid:vec3u,
                      @builtin(workgroup_id) tile:vec3u,
                      @builtin(local_invocation_index) lane:u32) {
    if lane==0u {atomicStore(&max_budget,0u);}
    workgroupBarrier();
    if all(gid.xy<textureDimensions(source)){
        let s=textureLoad(source,vec2i(gid.xy),0);
        let level=signal_level(s.rgb);
        atomicMax(&max_budget,denoise_budget(s.a/(level*level)));
    }
    workgroupBarrier();
    if lane==0u {textureStore(budget_out,vec2i(tile.xy),vec4u(atomicLoad(&max_budget)));}
}
@compute @workgroup_size(8,8)
fn cs_signal_filter(@builtin(global_invocation_id) gid:vec3u) {
    let dims=vec2i(textureDimensions(source));
    let p=vec2i(gid.xy);
    if !signal_inside(p,dims){return;}
    let c=textureLoad(source,p,0);
    let level=signal_level(c.rgb);
    let stride=i32(config.x&255u);
    let adaptive=(config.x&256u)!=0u;
    if adaptive && ((1u<<textureLoad(budget_tex,p/8,0).x)<=u32(stride) ||
        denoise_budget(c.a/(level*level))==0u){
        textureStore(output,p,c);return;
    }
    let g=surface(p,dims);
    if !usable(g){textureStore(output,p,c);return;}
    var total=36.0;
    var sum=c.rgb*total;
    var variance=c.a*total*total;
    for(var y=-2;y<=2;y++){
        for(var x=-2;x<=2;x++){
            if x==0 && y==0 {continue;}
            let q=p+vec2i(x,y)*stride;
            if !signal_inside(q,dims){continue;}
            let other=surface(q,dims);
            if !compatible(g,other){continue;}
            let s=textureLoad(source,q,0);
            let d=length(c.rgb-s.rgb)*0.57735027;
            var w=denoise_kernel(x,y)*denoise_normal_weight(dot(g.normal,other.normal),bitcast<f32>(config.w))*
                denoise_signal_weight(d,c.a+s.a,bitcast<f32>(config.z),0.015*level);
            if config.y==2u {w*=exp(-16.0*abs(g.rough-other.rough));}
            sum+=s.rgb*w; variance+=s.a*w*w; total+=w;
        }
    }
    let strength=select(1.0,smoothstep(0.2,0.5,g.rough),config.y==2u);
    textureStore(output,p,vec4f(mix(c.rgb,sum/total,strength),
        clamp(mix(c.a,variance/(total*total),strength),0.0,65504.0)));
}
@compute @workgroup_size(8,8)
fn cs_ao_output(@builtin(global_invocation_id) gid:vec3u){
    if any(gid.xy>=textureDimensions(source)){return;}
    let p=vec2i(gid.xy);
    let ao=clamp(textureLoad(source,p,0).r,0.0,1.0);
    textureStore(ao_output,p,vec4f(vec3f(ao),1.0));
}
@fragment
fn fs_signal_output(in:VsOut)->@location(0) vec4f{
    let p=vec2i(in.pos.xy);
    let s=textureLoad(source,p,0).rgb;
    if config.y==2u {return vec4f(textureLoad(base_color,p,0).rgb+s,1.0);}
    // The accumulation count is metadata, not a filtered color channel.
    return vec4f(s,textureLoad(metadata,p,0).a);
}
