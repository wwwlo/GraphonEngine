#import "sky_selected.wgsl"
#import "hybrid_surface_light.wgsl"
// The lattice only certifies unsigned *clearance* to triangles. Signs are always
// checked independently against the exact terrain column, even deep underground.
fn ac_placement_witness(p:vec3f)->bool {
    if !hybrid_cache_matches() {return false;}
    let s=hybrid_query(p);
    let margin=(1.+max(abs(p.x),max(abs(p.y),abs(p.z))))*2e-6;
    return s.valid!=0u && s.clearance>AC_PLACEMENT_CLEARANCE+margin;
}
fn ac_tile_invalid(tile:u32)->bool {return !terrain_header_valid(tile);}
fn ac_segment_tile(tile:u32,o:vec3f,d:vec3f,far:f32)->bool {
    // Same clipmap interval proof and exact thin-triangle refinement as incident
    // rays. A missing page falls through to triangles; a bad source blocks reuse.
    hybrid_bad_source=false;
    let candidate=trace_tile_candidate(tile,o,d,0.,far);
    return hybrid_bad_source || candidate.t>=0.;
}
fn ac_overflow_visible(o:vec3f,delta:vec3f)->bool {
    let extent=length(delta);
    if extent==0. {return true;}
    // No blanket bias / 1cm light-ray minimum: even a very short link may cross a wall.
    let far=bitcast<f32>(bitcast<u32>(extent)-1u);
    let c=hybrid_closest_candidate(HybridRay(vec4f(o,0),vec4f(delta/extent,far)));
    return c.t==HYBRID_VERIFIED_MISS;
}
fn ac_incident(o:vec3f,d:vec3f,limit:f32)->vec4f {
    if limit<=0.01 {return vec4f(selected_sky_radiance(d,0.),1);}
    let c=hybrid_closest_candidate(HybridRay(vec4f(o,0.01),vec4f(d,limit)));
    if c.t==HYBRID_VERIFIED_MISS {return vec4f(selected_sky_radiance(d,0.),1);}
    if c.t==HYBRID_INVALID {return vec4f(0);}
    // Emitter NEE visibility, if needed, is a different ray. Never recast d for shading.
    return vec4f(hybrid_hit_light(c,o,d),1);
}

// A positive result is a certificate about all current donors: each emitted
// from OUTSIDE every retained sphere, so every segment to a strict interior
// point crosses that sphere before the (open) receiver endpoint.
// Failure to find a certificate is not a visibility result. Preserve the full
// candidate/triangle/overflow path in that case, including on the work cap.
fn ac_receiver_in_sphere(p:vec3f)->bool {
    let words=arrayLength(&proxies);
    if words==0u {return false;}
    let h=proxies[0];let ns=u32(h.x);
    if ns==0u || ns>=words || !all(abs(p)<vec3f(1e15)) {return false;}
    let nb=u32(h.y);if nb>(words-1u-ns)/4u {return false;}
    let base=1u+ns+4u*nb;let nodes=u32(h.z);
    if nodes==0u || nodes>(words-base)/2u {return false;}
    let world_scale=max(abs(p.x),max(abs(p.y),abs(p.z)));
    // A small fixed stack / visit limit bounds the cost of a failed proof.
    // Typical terrain point queries need <40 visits. Threaded trees need no stack.
    var pending:array<u32,16>;var count=1u;var next=0u;
    if !PROXY_THREADED {pending[0]=0u;}
    for(var visits=0u;visits<96u;visits++){
        var node=next;
        if !PROXY_THREADED {
            if count==0u {return false;}
            count--;node=pending[count];
        }
        if node>=nodes {return false;}
        let j=base+2u*node;let a=proxies[j];let b=proxies[j+1u];
        let leaf=a.w<0.;
        if PROXY_THREADED {next=select(u32(a.w),node+2u,leaf);}
        if any(p<a.xyz) || any(p>b.xyz) {continue;}
        if !leaf {
            let left=proxy_left_child(node,a.w);
            if PROXY_THREADED {next=left;}
            else {
                if count+2u>16u {return false;}
                pending[count]=u32(b.w);pending[count+1u]=left;count+=2u;
            }
            continue;
        }
        if node+1u>=nodes || !(b.w>=0. && b.w<=4.) {return false;}
        let ids=vec4u(proxies[j+2u]);
        for(var i=0u;i<u32(b.w);i++){
            let id=ids[i];if id>=ns {continue;} // Never infer enclosure from an OBB or terrain tile.
            let sphere=proxies[1u+id];
            if !all(abs(sphere)<vec4f(1e15)) {continue;}
            let scale=max(world_scale,max(sphere.w,max(abs(sphere.x),max(abs(sphere.y),abs(sphere.z)))));
            let guard=max(0.001,(1.+scale)*2e-6);
            let safe=sphere.w-guard;
            let v=p-sphere.xyz;
            if safe>0. && dot(v,v)<safe*safe {return true;}
        }
    }
    return false;
}
