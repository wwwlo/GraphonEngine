// Standalone typed batch I/O around the same compact closest query used by GI.
struct HybridHit { position_t:vec4f, normal:vec4f, ids:vec4u, albedo_metal:vec4f, emissive_transmission:vec4f, ext:vec4f }
@group(0) @binding(0) var<storage,read> hybrid_rays:array<HybridRay>;
@group(0) @binding(1) var<storage,read_write> hybrid_hits:array<HybridHit>;
@group(1) @binding(0) var<storage,read> object_ids:array<vec2u>;

fn hybrid_empty(t:f32)->HybridHit {
    var h:HybridHit; h.position_t.w=t;h.ids=vec4u(0xffffffffu);return h;
}
fn hybrid_trace_closest(ray:HybridRay)->HybridHit {
    let h=proxies[0];
    if arrayLength(&object_ids)<u32(h.x)+u32(h.y) {return hybrid_empty(HYBRID_INVALID);}
    let candidate=hybrid_closest_candidate(ray);
    if candidate.t < 0. {return hybrid_empty(candidate.t);}
    let d=ray.direction_max.xyz;
    let p=ray.origin_min.xyz+d*candidate.t;
    let primitive=candidate.primitive;
    let face=candidate.face;
    let mat=proxy_material(primitive);
    return HybridHit(vec4f(p,candidate.t),vec4f(hybrid_normal(primitive,face,p,d),0.),
        vec4u(primitive,object_ids[primitive],face),mat.albedo_metal,mat.emissive,mat.ext);
}

// Tri-state visibility: an invalid request/source is never returned as clear.
fn hybrid_visibility(ray:HybridRay)->i32 {
    let t=hybrid_trace_closest(ray).position_t.w;
    return select(select(0,1,t== -1.),-1,t== -2.);
}

@compute @workgroup_size(64)
fn hybrid_dispatch(@builtin(global_invocation_id) id:vec3u) {
    if id.x>=hybrid_control.ray_count {return;}
    hybrid_work=HybridCounters(vec4u(0),vec4u(0));
    hybrid_hits[id.x]=hybrid_trace_closest(hybrid_rays[id.x]);
    hybrid_report(id.x);
}
