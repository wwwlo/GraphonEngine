// Classic Kuwahara in display code space. Reuse an inclusive tile-local summed-area table.
// One invocation per output pixel; border texels repeat, including for one-pixel dimensions.
struct Params { radius:u32, levels:u32, strength:f32, _pad:u32 }
@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var result: texture_storage_2d<r32uint, write>;
@group(0) @binding(2) var<uniform> p: Params;
// 16 x 16 output tile with at most eight halo texels per side; portable 16 KiB limit.
var<workgroup> prefix: array<vec4u,1024>;
fn sum_at(i:vec2i, stride:u32)->vec4u {
    if any(i<vec2i(0)){return vec4u(0);}
    return prefix[u32(i.y)*stride+u32(i.x)];
}
fn region(lo:vec2i,r:i32,stride:u32)->vec4u {
    let a=lo-1; let b=lo+r;
    return sum_at(b,stride)-sum_at(vec2i(a.x,b.y),stride)-sum_at(vec2i(b.x,a.y),stride)+sum_at(a,stride);
}
// Avoid cancellation and 64-bit multiplication. Center each channel on its integer
// mean: V=sum(|x-m|^2) - |sum(x)-n*m|^2/n. Lexicographic key is exact, even in 10-bit.
fn variance_key(s:vec4u,n:u32)->vec2u {
    let m=s.xyz/n; let rem=s.xyz-n*m;
    let centered=s.w-2u*dot(m,s.xyz)+n*dot(m,m);
    let rest=dot(rem,rem);
    return vec2u(centered-rest/n,n-1u-rest%n);
}
@compute @workgroup_size(16,16)
fn cs_kuwahara(@builtin(workgroup_id) group:vec3u,@builtin(local_invocation_index) lane:u32,@builtin(local_invocation_id) lid:vec3u){
    let size=vec2i(textureDimensions(source));
    let r=i32(p.radius); let tile=16u+2u*p.radius;
    let origin=vec2i(group.xy*16u)-r;
    for(var i=lane;i<tile*tile;i+=256u){
        let xy=origin+vec2i(vec2u(i%tile,i/tile));
        let c=vec3u(round(textureLoad(source,clamp(xy,vec2i(0),size-1),0).rgb*f32(p.levels)));
        prefix[i]=vec4u(c,dot(c,c));
    }
    workgroupBarrier();
    if lane<tile {
        var row=vec4u(0);
        for(var x=0u;x<tile;x++){let i=lane*tile+x;row+=prefix[i];prefix[i]=row;}
    }
    workgroupBarrier();
    if lane<tile {
        var col=vec4u(0);
        for(var y=0u;y<tile;y++){let i=y*tile+lane;col+=prefix[i];prefix[i]=col;}
    }
    workgroupBarrier();
    let pixel=vec2i(group.xy*16u+lid.xy);
    if any(pixel>=size){return;}
    let n=(p.radius+1u)*(p.radius+1u);
    var best=vec2u(0xffffffffu);
    var mean=vec3u(0);
    for(var k=0u;k<4u;k++){
        let lo=vec2i(lid.xy)+vec2i(i32(k&1u)*r,i32(k>>1u)*r);
        let s=region(lo,r,tile);
        let key=variance_key(s,n);
        if key.x<best.x || (key.x==best.x && key.y<best.y){best=key;mean=s.xyz;}
    }
    let raw=textureLoad(source,pixel,0);
    let rgb=mix(raw.rgb,vec3f(mean)/f32(n*p.levels),p.strength);
    let value=vec4f(rgb,raw.a);
    var code=pack4x8unorm(value);
    if p.levels==1023u {
        let v=vec4u(round(clamp(value,vec4f(0.),vec4f(1.))*vec4f(1023.,1023.,1023.,3.)));
        code=v.x|(v.y<<10u)|(v.z<<20u)|(v.w<<30u);
    }
    textureStore(result,pixel,vec4u(code));
}

@group(0) @binding(3) var filtered: texture_2d<u32>;
@vertex fn vs_fullscreen(@builtin(vertex_index) i:u32)->@builtin(position) vec4f {
    let v=array<vec2f,3>(vec2f(-1.,-1.),vec2f(3.,-1.),vec2f(-1.,3.));
    return vec4f(v[i],0.,1.);
}
@fragment fn fs_resolve(@builtin(position) pos:vec4f)->@location(0) vec4f {
    let c=textureLoad(filtered,vec2i(pos.xy),0).r;
    if p.levels==1023u{
        return vec4f(vec4u(c&1023u,(c>>10u)&1023u,(c>>20u)&1023u,c>>30u))/vec4f(1023.,1023.,1023.,3.);
    }
    return unpack4x8unorm(c);
}
