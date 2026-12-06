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
    let octant=u32(d.x>=0.0)| (u32(d.y>=0.0)<<1u) | (u32(d.z>=0.0)<<2u);
    // Two coarse world-space cell bits provide spatial locality within
    // direction octants. This is bucket sorting, not a full Morton sort.
    let cell=vec2u(abs(floor(clamp(p.origin_width.xz,vec2f(-1e8),vec2f(1e8))*0.25)));
    let spatial=(cell.x&1u)|((cell.y&1u)<<1u);
    return min(p.info.w,3u)*32u+octant*4u+spatial;
}

@compute @workgroup_size(64)
fn wf_generate(@builtin(global_invocation_id) id:vec3u) {
    let i=id.x;
    if i>=wf_params.tile.w {return;}
    let pixel=wf_params.tile.z+i;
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
    var p=WavePath(vec4f(near_p,0.0),vec4f(normalize(direction),spread),
        vec4f(1.0),vec4f(0.0),vec4u(pixel,rng,1u,0u));
    if !rt_enabled() {
        // Match the existing proxy fallback when a triangle arena could
        // not be allocated. No queued ray is emitted for this pixel.
        wf_store_sample(pixel,trace_path(near_p,direction,&rng));
        p.info.z=0u;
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
        vec4f(h.normal,h.ior),vec4f(h.geometric_normal,f32(h.front_face)),
        vec4f(h.albedo,h.shading_model),vec4f(h.emissive,h.cone_width),
        vec4f(h.custom_diffuse,h.cone_spread));
}
@compute @workgroup_size(64)
fn wf_shade(@builtin(global_invocation_id) id:vec3u) {
    if id.x>=atomicLoad(&wf_control[WF_COUNT]) {return;}
    let i=wf_queue[id.x];
    var p=wf_paths[i];
    let h=wf_hits[i];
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
    var ray=wf_ray(p);
    var throughput=p.throughput.xyz;
    var radiance=p.radiance.xyz;
    var rng=p.info.y;
    var kind=p.info.w;
    let alive=pt_triangle_step(&ray,&throughput,&radiance,&rng,hit,frame.sun_dir.w*0.2,&kind);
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
