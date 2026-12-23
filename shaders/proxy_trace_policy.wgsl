@group(1) @binding(9) var<storage, read> proxies: array<vec4f>;
// The standard GI/SSR/WebRay pipelines keep their entry-only primitive and tile semantics.
const GE_HYBRID_RAY: bool = false;
struct TraceTileHit { t:f32, face:u32 }
fn trace_tile_candidate(tile:u32,o:vec3f,d:vec3f,lo:f32,hi:f32)->TraceTileHit {
    return TraceTileHit(terrain_trace(tile,o,d,lo,hi),0xffffffffu);
}

fn trace_shadow_tile(tile:u32,o:vec3f,d:vec3f,lo:f32,hi:f32)->bool {
    return terrain_occluded(tile,o,d,lo,hi);
}
