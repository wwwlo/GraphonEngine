// Injected only when the device opted into EXPERIMENTAL_RAY_QUERY.
@group(2) @binding(0) var rt_native_tlas: acceleration_structure;
// [enabled,instance_count,total_slots,0], instance descriptors, triangle maps.
@group(2) @binding(1) var<storage, read> rt_native_map: array<vec4u>;

fn rt_native_shade(ray:Ray,intersection:RayIntersection,any_hit:bool)->TriangleHit {
    var miss:TriangleHit;
    miss.t=-1.0;
    let native_header=rt_native_map[0];
    let id=intersection.instance_custom_data;
    if(id>=native_header.y || id+1u>=arrayLength(&rt_native_map)){return miss;}
    let desc=rt_native_map[1u+id];
    if(intersection.primitive_index>=desc.z || desc.y>=native_header.z ||
       intersection.primitive_index>=native_header.z-desc.y){return miss;}
    let map_index=desc.y+intersection.primitive_index;
    if(map_index>=arrayLength(&rt_native_map)){return miss;}
    let base=rt_base();
    let header=bitcast<vec4u>(proxies[base]);
    if(desc.x>=header.z || header.z-desc.x<RT_INSTANCE_SLOTS){return miss;}
    let tri=rt_native_map[map_index];
    return rt_shade_candidate(base,header.z,desc.x,ray,tri,
        vec3f(intersection.t,intersection.barycentrics),any_hit);
}

fn rt_hardware_trace(ray:Ray,any_hit:bool)->TriangleHit {
    var miss:TriangleHit;
    miss.t=-1.0;
    if(ray.t_max<=ray.t_min){return miss;}
    var rq:ray_query;
    rayQueryInitialize(&rq,rt_native_tlas,
        RayDesc(0u,ray.mask,ray.t_min,ray.t_max,ray.origin,ray.direction));
    while(rayQueryProceed(&rq)){
        let candidate=rayQueryGetCandidateIntersection(&rq);
        if PT_AUDIT_PAGE == 2u { pt_audit_rays.w++; }
        if(candidate.kind==RAY_QUERY_INTERSECTION_TRIANGLE &&
           rt_native_shade(ray,candidate,true).t>0.0){
            rayQueryConfirmIntersection(&rq);
            if(any_hit){rayQueryTerminate(&rq);}
        }
    }
    let intersection=rayQueryGetCommittedIntersection(&rq);
    if(intersection.kind!=RAY_QUERY_INTERSECTION_TRIANGLE){return miss;}
    return rt_native_shade(ray,intersection,any_hit);
}
