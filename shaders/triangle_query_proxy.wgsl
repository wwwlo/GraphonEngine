// Lightweight implementation of the shared Ray/TriangleHit ABI.
// Proxy and screen-space modes must never traverse triangle geometry.
fn rt_enabled() -> bool { return false; }
fn rt_trace_impl(ray: Ray, any_hit: bool, count_stats: bool) -> TriangleHit {
    var miss: TriangleHit;
    miss.t = -1.0;
    return miss;
}
fn trace_surface(ray: Ray) -> TriangleHit { return rt_trace_impl(ray, false, false); }
fn trace_any(ray: Ray) -> bool { return false; }
fn rt_debug_bounds(ray: Ray, blas: bool) -> f32 { return -1.0; }
fn rt_direct_light(hit: TriangleHit, surface: vec3f) -> vec3f { return vec3f(0.0); }

fn rt_direct_light_visibility(hit:TriangleHit,surface:vec3f,mask:vec2u,precomputed:bool)->vec3f { return vec3f(0.0); }
