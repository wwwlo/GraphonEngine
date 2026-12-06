// Appended to the shared pathtrace module. One path owns one pixel; queues
// contain indices rather than copied ray payloads. Tile-local buffers bound
// memory independently of render resolution.
struct WavePath {
    origin_width: vec4f,
    direction_spread: vec4f,
    throughput: vec4f,
    radiance: vec4f,
    info: vec4u, // pixel, RNG, active, ray class
}
struct WaveHit {
    t_material: vec4f,
    normal_ior: vec4f,
    geometric_face: vec4f,
    albedo_model: vec4f,
    emissive_width: vec4f,
    custom_spread: vec4f,
}
struct WaveParams {
    tile: vec4u, // width, height, first pixel, count
    options: vec4u, // sort enabled, bounce, last bounce, reserved
}
@group(1) @binding(31) var<storage,read_write> wf_paths:array<WavePath>;
@group(1) @binding(32) var<storage,read_write> wf_hits:array<WaveHit>;
@group(1) @binding(33) var<storage,read_write> wf_queue:array<u32>;
@group(1) @binding(34) var<storage,read_write> wf_control:array<atomic<u32>>;
@group(1) @binding(35) var<uniform> wf_params:WaveParams;
const WF_BINS:u32=128u;
const WF_ARGS:u32=256u;
const WF_COUNT:u32=259u;
const WF_SHADOW_BINS:u32=260u;
const WF_SHADOW_CURSOR:u32=293u;
const WF_SHADOW_ARGS:u32=326u;
const WF_SHADOW_COUNT:u32=329u;
const WF_VALIDATION:u32=330u;
const WF_MASKS:u32=334u;
const WF_LIGHTS:u32=33u;

fn wf_ray(p:WavePath)->Ray {
    return Ray(p.origin_width.xyz,p.direction_spread.xyz,RT_MIN_T,1e30,
        RT_GEOMETRY_MASK,p.origin_width.w,p.direction_spread.w);
}
fn wf_store_sample(pixel:u32,radiance:vec3f) {
    var color=radiance;
    if any(!(abs(color)<vec3f(1e30))) {color=vec3f(0.0);}
    pt_sample[pixel]=vec4f(color,1.0);
}
fn wf_key(p:WavePath)->u32 {
    if wf_params.options.x==0u {return 0u;}
    let d=p.direction_spread.xyz;
    let octant=select(0u,1u,d.x>=0.0)| (select(0u,1u,d.y>=0.0)<<1u) | (select(0u,1u,d.z>=0.0)<<2u);
    // Two coarse world-space cell bits provide spatial locality within
    // direction octants. This is bucket sorting, not a full Morton sort.
    let cell=vec2u(abs(floor(clamp(p.origin_width.xz,vec2f(-1e8),vec2f(1e8))*0.25)));
    let spatial=(cell.x&1u)|((cell.y&1u)<<1u);
    return min(p.info.w,3u)*32u+octant*4u+spatial;
}

fn wf_camera(pixel:u32)->WavePath {
    let dims=wf_params.tile.xy;
    let px=vec2u(pixel%dims.x,pixel/dims.x);
    var rng=(px.x*1973u+px.y*9277u+u32(frame.shadows.y+0.5)*26699u)|1u;
    let jitter=vec2f(random_float(&rng),random_float(&rng))-vec2f(0.5);
    let uv=(vec2f(px)+jitter)/vec2f(dims);
    let ndc=vec2f(uv.x*2.0-1.0,1.0-uv.y*2.0);
    let near_clip=frame.inv_view_proj*vec4f(ndc,0.0,1.0);
    let near_p=near_clip.xyz/near_clip.w;
    let far_clip=frame.inv_view_proj*vec4f(ndc,1.0,1.0);
    let far_p=far_clip.xyz/far_clip.w;
    let direction=normalize(far_p-near_p);
    let projection=frame.view_proj*frame.inv_view;
    let spread=1.0/max(1.0,abs(projection[1].y)*frame.viewport.y);
    return WavePath(vec4f(near_p,0.0),vec4f(direction,spread),
        vec4f(1.0),vec4f(0.0),vec4u(pixel,rng,1u,0u));
}
@compute @workgroup_size(64)
fn wf_generate(@builtin(global_invocation_id) id:vec3u) {
    let i=id.x;
    if i>=wf_params.tile.w {return;}
    let pixel=wf_params.tile.z+i;
    var p=wf_camera(pixel);
    if !rt_enabled() {
        var rng=p.info.y;
        wf_store_sample(pixel,trace_path(p.origin_width.xyz,p.direction_spread.xyz,&rng));
        p.info.z=0u;
    } else {
        p.direction_spread=vec4f(normalize(p.direction_spread.xyz),p.direction_spread.w);
    }
    wf_paths[i]=p;
}

@compute @workgroup_size(64)
fn wf_histogram(@builtin(global_invocation_id) id:vec3u) {
    if id.x>=wf_params.tile.w {return;}
    let p=wf_paths[id.x];
    if p.info.z!=0u {atomicAdd(&wf_control[wf_key(p)],1u);}
}
@compute @workgroup_size(1)
fn wf_prefix() {
    var sum=0u;
    for(var i=0u;i<WF_BINS;i+=1u) {
        let count=atomicLoad(&wf_control[i]);
        atomicStore(&wf_control[WF_BINS+i],sum);
        sum+=count;
    }
    atomicStore(&wf_control[WF_ARGS],(sum+63u)/64u);
    atomicStore(&wf_control[WF_ARGS+1u],1u);
    atomicStore(&wf_control[WF_ARGS+2u],1u);
    atomicStore(&wf_control[WF_COUNT],sum);
}
@compute @workgroup_size(64)
fn wf_scatter(@builtin(global_invocation_id) id:vec3u) {
    if id.x>=wf_params.tile.w {return;}
    let p=wf_paths[id.x];
    if p.info.z==0u {return;}
    let dst=atomicAdd(&wf_control[WF_BINS+wf_key(p)],1u);
    if dst<wf_params.tile.w {wf_queue[dst]=id.x;}
}
@compute @workgroup_size(64)
fn wf_intersect(@builtin(global_invocation_id) id:vec3u) {
    if id.x>=atomicLoad(&wf_control[WF_COUNT]) {return;}
    let i=wf_queue[id.x];
    let h=trace_surface(wf_ray(wf_paths[i]));
    wf_hits[i]=WaveHit(vec4f(h.t,h.metallic,h.transmission,h.roughness),
        vec4f(h.normal,h.ior),vec4f(h.geometric_normal,select(0.0,1.0,h.front_face)),
        vec4f(h.albedo,h.shading_model),vec4f(h.emissive,h.cone_width),
        vec4f(h.custom_diffuse,h.cone_spread));
}
fn wf_decode_hit(h:WaveHit)->TriangleHit {
    var hit:TriangleHit;
    hit.t=h.t_material.x;
    hit.metallic=h.t_material.y;
    hit.transmission=h.t_material.z;
    hit.roughness=h.t_material.w;
    hit.normal=h.normal_ior.xyz;
    hit.ior=h.normal_ior.w;
    hit.geometric_normal=h.geometric_face.xyz;
    hit.front_face=h.geometric_face.w!=0.0;
    hit.albedo=h.albedo_model.xyz;
    hit.shading_model=h.albedo_model.w;
    hit.emissive=h.emissive_width.xyz;
    hit.cone_width=h.emissive_width.w;
    hit.custom_diffuse=h.custom_spread.xyz;
    hit.cone_spread=h.custom_spread.w;
    return hit;
}
struct WaveShadow { ray:Ray, valid:bool }
fn wf_shadow(p:WavePath,h:TriangleHit,light:u32)->WaveShadow {
    var result:WaveShadow;
    if h.t<=0.0 || h.transmission>0.5 || h.shading_model>=0.25 {return result;}
    let origin=p.origin_width.xyz+p.direction_spread.xyz*h.t+h.geometric_normal*0.001;
    var direction:vec3f;
    var limit=1e30;
    if light==0u {
        if frame.sun_dir.w<=0.0 {return result;}
        direction=normalize(frame.sun_dir.xyz);
    } else {
        if light>min(u32(frame.params.w+0.5),32u) {return result;}
        let pl=point_lights[light-1u];
        let to_light=pl.pos_radius.xyz-origin;
        limit=length(to_light);
        if limit>=pl.pos_radius.w || limit<=RT_MIN_T {return result;}
        direction=to_light/limit;
    }
    if max(dot(h.normal,direction),0.0)<=0.0 || dot(h.geometric_normal,direction)<=0.0 {return result;}
    result.ray=Ray(origin,direction,RT_MIN_T,limit,RT_SHADOW_MASK,h.cone_width,h.cone_spread);
    result.valid=true;
    return result;
}

// Classify shadow requests by light. The two words per path first hold
// eligibility, then occlusion bits; only atomic OR is shared by requests.
@compute @workgroup_size(64)
fn wf_shadow_histogram(@builtin(global_invocation_id) id:vec3u) {
    if id.x>=atomicLoad(&wf_control[WF_COUNT]) {return;}
    let i=wf_queue[id.x];
    let p=wf_paths[i];
    let h=wf_decode_hit(wf_hits[i]);
    var mask=vec2u(0u);
    for(var light=0u;light<WF_LIGHTS;light+=1u) {
        if wf_shadow(p,h,light).valid {
            mask[light/32u]|=1u<<(light%32u);
            atomicAdd(&wf_control[WF_SHADOW_BINS+light],1u);
        }
    }
    atomicStore(&wf_control[WF_MASKS+i*2u],mask.x);
    atomicStore(&wf_control[WF_MASKS+i*2u+1u],mask.y);
}
@compute @workgroup_size(1)
fn wf_shadow_prefix() {
    var sum=0u;
    for(var light=0u;light<WF_LIGHTS;light+=1u) {
        let count=atomicLoad(&wf_control[WF_SHADOW_BINS+light]);
        atomicStore(&wf_control[WF_SHADOW_CURSOR+light],sum);
        sum+=count;
    }
    atomicStore(&wf_control[WF_SHADOW_ARGS],(sum+63u)/64u);
    atomicStore(&wf_control[WF_SHADOW_ARGS+1u],1u);
    atomicStore(&wf_control[WF_SHADOW_ARGS+2u],1u);
    atomicStore(&wf_control[WF_SHADOW_COUNT],sum);
}
@compute @workgroup_size(64)
fn wf_shadow_scatter(@builtin(global_invocation_id) id:vec3u) {
    if id.x>=atomicLoad(&wf_control[WF_COUNT]) {return;}
    let i=wf_queue[id.x];
    let mask=vec2u(atomicLoad(&wf_control[WF_MASKS+i*2u]),atomicLoad(&wf_control[WF_MASKS+i*2u+1u]));
    for(var light=0u;light<WF_LIGHTS;light+=1u) {
        if (mask[light/32u]&(1u<<(light%32u)))!=0u {
            let dst=atomicAdd(&wf_control[WF_SHADOW_CURSOR+light],1u);
            wf_queue[wf_params.tile.w+dst]=i*WF_LIGHTS+light;
        }
    }
    atomicStore(&wf_control[WF_MASKS+i*2u],0u);
    atomicStore(&wf_control[WF_MASKS+i*2u+1u],0u);
}
@compute @workgroup_size(64)
fn wf_shadow_trace(@builtin(global_invocation_id) id:vec3u) {
    if id.x>=atomicLoad(&wf_control[WF_SHADOW_COUNT]) {return;}
    let request=wf_queue[wf_params.tile.w+id.x];
    let i=request/WF_LIGHTS;
    let light=request%WF_LIGHTS;
    let shadow=wf_shadow(wf_paths[i],wf_decode_hit(wf_hits[i]),light);
    if shadow.valid && trace_any(shadow.ray) {
        atomicOr(&wf_control[WF_MASKS+i*2u+light/32u],1u<<(light%32u));
    }
}

@compute @workgroup_size(64)
fn wf_shade(@builtin(global_invocation_id) id:vec3u) {
    if id.x>=atomicLoad(&wf_control[WF_COUNT]) {return;}
    let i=wf_queue[id.x];
    var p=wf_paths[i];
    let hit=wf_decode_hit(wf_hits[i]);
    var ray=wf_ray(p);
    var throughput=p.throughput.xyz;
    var radiance=p.radiance.xyz;
    var rng=p.info.y;
    var kind=p.info.w;
    let mask=vec2u(atomicLoad(&wf_control[WF_MASKS+i*2u]),atomicLoad(&wf_control[WF_MASKS+i*2u+1u]));
    let alive=pt_triangle_step(&ray,&throughput,&radiance,&rng,hit,frame.sun_dir.w*0.2,&kind,mask,true);
    p.origin_width=vec4f(ray.origin,ray.cone_width);
    p.direction_spread=vec4f(ray.direction,ray.cone_spread);
    p.throughput=vec4f(throughput,0.0);
    p.radiance=vec4f(radiance,0.0);
    p.info.y=rng;
    p.info.w=kind;
    if !alive || wf_params.options.y>=wf_params.options.z {
        p.info.z=0u;
        wf_store_sample(p.info.x,radiance);
    }
    wf_paths[i]=p;
}

// Opt-in test only: same pixel, same frame, same initial RNG. Compare
// raw samples before temporal accumulation and denoising.
@compute @workgroup_size(64)
fn wf_validate(@builtin(global_invocation_id) id:vec3u) {
    if id.x>=wf_params.tile.w {return;}
    let pixel=wf_params.tile.z+id.x;
    let p=wf_camera(pixel);
    var rng=p.info.y;
    var expected=trace_path(p.origin_width.xyz,p.direction_spread.xyz,&rng);
    if any(!(abs(expected)<vec3f(1e30))) {expected=vec3f(0.0);}
    let actual=pt_sample[pixel].rgb;
    let delta=abs(actual-expected);
    let error=max(delta.x,max(delta.y,delta.z));
    atomicAdd(&wf_control[WF_VALIDATION],1u);
    if any(!(delta<=vec3f(1e-3)+abs(expected)*1e-3)) {
        atomicAdd(&wf_control[WF_VALIDATION+1u],1u);
    }
    if error>=0.0 && error<1e30 {
        atomicMax(&wf_control[WF_VALIDATION+2u],bitcast<u32>(error));
    }
    if wf_paths[id.x].info.z!=0u {atomicAdd(&wf_control[WF_VALIDATION+3u],1u);}
}
