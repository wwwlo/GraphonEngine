// A confirmed hit always comes from a triangle or an analytic proxy. Neither the sign of
// an interpolated distance nor a zero safe step is a hit. Private counters are per ray.
const GE_HYBRID_RAY: bool = true;
struct TraceTileHit { t:f32, face:u32 }
struct HybridCounters { steps:vec4u, fallback:vec4u }
var<private> hybrid_work:HybridCounters;
var<private> hybrid_bad_source:bool;
struct HybridControl { source_key:vec2u, max_steps:u32, ray_count:u32 }
// Each consumer supplies its own resource group and compile-time counter policy.

fn trace_tile_candidate(tile:u32,o:vec3f,d:vec3f,lo:f32,hi:f32)->TraceTileHit {
    let miss=TraceTileHit(-1.,0xffffffffu);
    if !terrain_header_valid(tile) { hybrid_bad_source=true; return miss; }
    let span=ge_terrain_span(tile,o,d,lo,hi);
    if span.x>span.y {return miss;}
    if hybrid_instrumented() { hybrid_work.steps.x++; }
    // This older static per-tile bound does not depend on clipmap residency.
    if ge_terrain_certified_miss(tile,o,d,span) { return miss; }
    var cursor=span.x;
    if hybrid_cache_matches() {
        let speed=length(d);
        // For short spans a single ball at the midpoint can certify both ends.
        // If it cannot, never discard the untested prefix in front of that point.
        let use_midpoint=(span.y-span.x)*speed<=hybrid_diameter();
        for (var k=0u; k<hybrid_control.max_steps; k++) {
            // Account separately for position reconstruction, ray parameter arithmetic and FP16
            // sampling. clip_sample already subtracts the certified sample/footprint error.
            let probe=select(cursor,cursor+0.5*(span.y-cursor),use_midpoint);
            let p=o+probe*d;
            let scale=max(max(abs(o.x),max(abs(o.y),abs(o.z))),abs(probe)*speed);
            let margin=(1.+scale)*0.000002 + span.z;
            let step=hybrid_ray_query(p,d/speed,use_midpoint,margin);
            if hybrid_instrumented() { hybrid_work.steps.y++; }
            if step.valid==0u {
                if hybrid_instrumented() { if step.reason==6u {hybrid_work.fallback.z++;}
                    else if step.reason>=3u { hybrid_work.fallback.y++; }
                    else { hybrid_work.fallback.x++; } }
                break;
            }
            let advance=(step.clearance-margin)/speed;
            if advance>max(probe-cursor,span.y-probe) { if hybrid_instrumented() { hybrid_work.steps.z++; } return miss; }
            // No clamped minimum step: thin sheets or a quantized zero require exact refinement.
            if use_midpoint { if hybrid_instrumented() {hybrid_work.fallback.z++;} break; }
            let next=cursor+advance;
            if !(advance>margin/speed && next>cursor && next<=span.y) {
                if hybrid_instrumented() { hybrid_work.fallback.z++; } break;
            }
            cursor=next;
            if hybrid_instrumented() && k+1u==hybrid_control.max_steps { hybrid_work.fallback.w++; }
        }
        if hybrid_instrumented() && hybrid_control.max_steps==0u {hybrid_work.fallback.w++;}
    } else if hybrid_instrumented() { hybrid_work.fallback.x++; }
    if hybrid_instrumented() { hybrid_work.steps.w++; }
    // Trace with the original origin and unit direction: shifting the origin here changes
    // watertight shared-edge tests. Use the original ray lower bound until we have a proof.
    let refined=ge_terrain_refine(tile,o,d,lo,hi,cursor,span.y,false,true);
    return TraceTileHit(refined.t,refined.face);
}

// A *different* ray from the receiver query: stop at its first blocker.
// Missing/corrupt terrain is not clear. Endpoints are open at the light;
// the caller has already converted the upper endpoint to a closed float.
fn trace_shadow_tile(tile:u32,o:vec3f,d:vec3f,lo:f32,hi:f32)->bool {
    if !terrain_header_valid(tile) {return true;}
    let span=ge_terrain_span(tile,o,d,lo,hi);
    if span.x>span.y || ge_terrain_certified_miss(tile,o,d,span) {return false;}
    return ge_terrain_refine(tile,o,d,lo,hi,span.x,span.y,true,true).t>=0.;
}
