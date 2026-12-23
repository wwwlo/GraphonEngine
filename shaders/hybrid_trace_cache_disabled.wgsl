struct HybridNoCache {valid:u32,reason:u32,clearance:f32}
fn hybrid_diameter()->f32{return 0.;}
fn hybrid_cache_matches()->bool {return false;}
fn hybrid_query(p:vec3f)->HybridNoCache {return HybridNoCache(0u,1u,0.);}
fn hybrid_ray_query(p:vec3f,unit_dir:vec3f,midpoint:bool,origin_error:f32)->HybridNoCache {return hybrid_query(p);}
