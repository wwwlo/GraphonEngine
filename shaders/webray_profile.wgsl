// Opt-in staged execution of the ordinary G-buffer WebRay estimator. Four paths
// are generated in order, not in parallel: the next cosine direction depends on
// precisely how many random numbers the preceding path consumed.
struct WrPath {
    origin_width: vec4f,
    direction_spread: vec4f,
    throughput: vec4f,
    radiance: vec4f,
    info: vec4u, // rng (never bitcast to float), active, receiver, reserved
}
struct WrHit {
    normal_t: vec4f,
    geom_face: vec4f,
    albedo_metal: vec4f,
    emit_trans: vec4f,
    custom_model: vec4f,
    rough_ior_cone: vec4f,
}
@group(1) @binding(31) var<storage,read_write> wr_paths: array<WrPath>;
@group(1) @binding(32) var<storage,read_write> wr_hits: array<WrHit>;

fn wr_generate(px: vec2u, first: bool) {
    let dims = textureDimensions(g_depth);
    if any(px >= dims) { return; }
    let i = px.y*dims.x+px.x;
    var rng=(px.x*1973u+px.y*9277u+u32(frame.shadows.y+0.5)*26699u)|1u;
    var total=vec3f(0.0);
    if !first {
        let prev=wr_paths[i];
        rng=prev.info.x;
        total=pt_sample[i].rgb+prev.radiance.xyz;
    }
    pt_sample[i]=vec4f(total,1.0);
    let depth=textureLoad(g_depth,vec2i(px),0);
    var p: WrPath;
    if depth<1.0 {
        let uv=(vec2f(px)+vec2f(0.5))/vec2f(dims);
        let n=g1_normal_world(textureLoad(g_normal_rough,vec2i(px),0));
        let ro=world_pos(uv,depth)+n*0.01;
        var rd=cosine_hemisphere(n,&rng);
        var width=0.0;
        var spread=0.0;
        if rt_enabled() {
            let projection=frame.view_proj*frame.inv_view;
            let denom=max(1.0,abs(projection[1].y)*frame.viewport.y);
            width=abs((frame.view*vec4f(ro,1.0)).z)/denom;
            spread=1.0/denom;
            rd=normalize(rd);
        }
        p.origin_width=vec4f(ro,width);
        p.direction_spread=vec4f(rd,spread);
        p.throughput=vec4f(1.0);
        p.info=vec4u(rng,1u,1u,0u);
    }
    wr_paths[i]=p;
}

@compute @workgroup_size(8,8)
fn wr_first(@builtin(global_invocation_id) id:vec3u) { wr_generate(id.xy,true); }
@compute @workgroup_size(8,8)
fn wr_next(@builtin(global_invocation_id) id:vec3u) { wr_generate(id.xy,false); }

fn wr_proxy_result(t: PtHit) -> WrHit {
    var h: WrHit;
    h.normal_t=vec4f(t.n,t.t);
    h.albedo_metal=vec4f(t.albedo,t.metal);
    h.emit_trans=vec4f(t.emissive,t.transmission);
    h.rough_ior_cone=vec4f(t.roughness,t.ior,0.0,0.0);
    return h;
}

fn wr_ray(p: WrPath)->Ray {
    return Ray(p.origin_width.xyz,p.direction_spread.xyz,RT_MIN_T,1e30,
               RT_GEOMETRY_MASK,p.origin_width.w,p.direction_spread.w);
}
@compute @workgroup_size(8,8)
fn wr_intersect(@builtin(global_invocation_id) id:vec3u) {
    let dims=textureDimensions(g_depth);
    if any(id.xy>=dims) {return;}
    let i=id.y*dims.x+id.x;
    let p=wr_paths[i];
    if p.info.y==0u {return;}
    var h:WrHit;
    if rt_enabled() {
        let t=trace_surface(wr_ray(p));
        h.normal_t=vec4f(t.normal,t.t);
        h.geom_face=vec4f(t.geometric_normal,select(0.0,1.0,t.front_face));
        h.albedo_metal=vec4f(t.albedo,t.metallic);
        h.emit_trans=vec4f(t.emissive,t.transmission);
        h.custom_model=vec4f(t.custom_diffuse,t.shading_model);
        h.rough_ior_cone=vec4f(t.roughness,t.ior,t.cone_width,t.cone_spread);
    } else {
        h=wr_proxy_result(hit_scene(p.origin_width.xyz,p.direction_spread.xyz));
    }
    wr_hits[i]=h;
}

// Proxy-only opt-in: reuse the first vec4 of the hit slot for (id, _, _, t)
// between passes; no additional scratch allocation. Resolve overwrites it.
@compute @workgroup_size(8,8)
fn wr_proxy_geometry(@builtin(global_invocation_id) id: vec3u) {
    let dims=textureDimensions(g_depth);
    if any(id.xy>=dims) {return;}
    let i=id.y*dims.x+id.x;
    let p=wr_paths[i];
    if p.info.y==0u {return;}
    var proxy_id: u32;
    let t=proxy_trace_id(p.origin_width.xyz,p.direction_spread.xyz,&proxy_id);
    wr_hits[i].normal_t=vec4f(f32(proxy_id),0.0,0.0,t);
}

@compute @workgroup_size(8,8)
fn wr_proxy_resolve(@builtin(global_invocation_id) id: vec3u) {
    let dims=textureDimensions(g_depth);
    if any(id.xy>=dims) {return;}
    let i=id.y*dims.x+id.x;
    let p=wr_paths[i];
    if p.info.y==0u {return;}
    let raw=wr_hits[i].normal_t;
    wr_hits[i]=wr_proxy_result(resolve_proxy_hit(
        p.origin_width.xyz,p.direction_spread.xyz,raw.w,u32(raw.x)));
}

@compute @workgroup_size(8,8)
fn wr_shade(@builtin(global_invocation_id) id:vec3u) {
    let dims=textureDimensions(g_depth);
    if any(id.xy>=dims) {return;}
    let i=id.y*dims.x+id.x;
    var p=wr_paths[i];
    if p.info.y==0u {return;}
    let h=wr_hits[i];
    var throughput=p.throughput.xyz;
    var radiance=p.radiance.xyz;
    var rng=p.info.x;
    var live=false;
    if rt_enabled() {
        var t:TriangleHit;
        t.normal=h.normal_t.xyz; t.t=h.normal_t.w;
        t.geometric_normal=h.geom_face.xyz; t.front_face=h.geom_face.w!=0.0;
        t.albedo=h.albedo_metal.xyz; t.metallic=h.albedo_metal.w;
        t.emissive=h.emit_trans.xyz; t.transmission=h.emit_trans.w;
        t.custom_diffuse=h.custom_model.xyz; t.shading_model=h.custom_model.w;
        t.roughness=h.rough_ior_cone.x; t.ior=h.rough_ior_cone.y;
        t.cone_width=h.rough_ior_cone.z; t.cone_spread=h.rough_ior_cone.w;
        var kind=0u;
        var ray=wr_ray(p);
        live=pt_triangle_step(&ray,&throughput,&radiance,&rng,t,0.0,&kind,vec2u(0u),false);
        p.origin_width=vec4f(ray.origin,ray.cone_width);
        p.direction_spread=vec4f(ray.direction,ray.cone_spread);
    } else {
        let hit=PtHit(0u,h.normal_t.w,h.normal_t.xyz,h.albedo_metal.xyz,h.emit_trans.xyz,
            h.albedo_metal.w,h.emit_trans.w,h.rough_ior_cone.x,h.rough_ior_cone.y);
        var ro=p.origin_width.xyz;
        var rd=p.direction_spread.xyz;
        live=pt_proxy_indirect_step(&ro,&rd,&throughput,&radiance,&rng,hit);
        p.origin_width=vec4f(ro,0.0);
        p.direction_spread=vec4f(rd,0.0);
    }
    p.throughput=vec4f(throughput,0.0);
    p.radiance=vec4f(radiance,0.0);
    p.info.x=rng; p.info.y=u32(live);
    wr_paths[i]=p;
}

@compute @workgroup_size(8,8)
fn wr_reduce(@builtin(global_invocation_id) id:vec3u) {
    let dims=textureDimensions(g_depth);
    if any(id.xy>=dims) {return;}
    let i=id.y*dims.x+id.x;
    let p=wr_paths[i];
    var color=vec3f(0.0);
    if p.info.z!=0u {
        let sum=pt_sample[i].rgb+p.radiance.xyz;
        color=textureLoad(g_albedo_ao,vec2i(id.xy),0).rgb*(sum/f32(PT_INDIRECT_RAYS));
        if any(!(abs(color)<vec3f(1e30))) {color=vec3f(0.0);}
    }
    pt_sample[i]=vec4f(color,1.0);
}
