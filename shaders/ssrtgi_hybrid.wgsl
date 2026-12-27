#import "hybrid_surface_light.wgsl"
// World fallback for the ordinary RGB/YCoCg receiver. The CPU binds only a published
// exact arena. Optional clip pages certify empty intervals, never radiance or occupancy.
fn ssrtgi_tile_work()->vec3u {
    return vec3u(hybrid_work.steps.y,hybrid_work.steps.w,hybrid_work.steps.z);
}
fn ssrtgi_world_miss(screen_miss:TraceHit,ro:vec3f,rd:vec3f,dir:vec3f,limit:f32)->GiRayResult {
    if PT_AUDIT_PAGE == 10u || PT_AUDIT_PAGE == 13u {audit_ssrtgi_routes.w++;}
    var hit=screen_miss;
    // The origin was already offset along the normal. Preserve the legacy open ray minimum
    // independently to avoid introducing self-intersections when switching geometry.
    let candidate=hybrid_closest_candidate(HybridRay(vec4f(ro,0.01),vec4f(rd,limit)));
    if candidate.t==HYBRID_VERIFIED_MISS {
        if PT_AUDIT_PAGE == 11u {audit_ssrtgi_outcomes.y++;}
        return GiRayResult(hit,selected_sky_radiance(dir,0.));
    }
    if candidate.t==HYBRID_INVALID {
        if PT_AUDIT_PAGE == 11u {audit_ssrtgi_outcomes.z++;}
        hit.source=HIT_UNKNOWN;
        return GiRayResult(hit,vec3f(0)); // excluded from both fresh GI and temporal mass
    }
    if PT_AUDIT_PAGE == 11u {audit_ssrtgi_outcomes.x++;}
    hit.source=HIT_PROXY;
    hit.dist=candidate.t;
    // These are distinct emitter visibility rays on the very same authoritative arena.
    return GiRayResult(hit,hybrid_hit_light(candidate,ro,rd));
}
