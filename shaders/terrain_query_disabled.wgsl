// No resident terrain records: this specialization cannot access terrain payloads,
// even on drivers that do not fold uniform branches or inline a large micro-BVH.
const GE_TERRAIN_PROGRAM: bool = false;
fn terrain_trace(tile:u32, o:vec3f, d:vec3f, lo:f32, hi:f32)->f32 {return -1.;}
fn terrain_occluded(tile:u32, o:vec3f, d:vec3f, lo:f32, hi:f32)->bool {return false;}
fn terrain_normal(tile:u32, p:vec3f)->vec3f {return vec3f(0.,1.,0.);}
fn terrain_near(tile:u32, p:vec3f, radius:f32)->bool {return false;}
fn terrain_reuse_blocked(tile:u32, p:vec3f)->bool {return false;}
