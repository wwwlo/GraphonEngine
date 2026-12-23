// Shared by standalone and inlined transport. No writable buffers, stable-ID tables
// or full hit payload are needed by a caller that shades immediately on the GPU.
struct HybridRay { origin_min:vec4f, direction_max:vec4f }
struct HybridCandidate { t:f32, primitive:u32, face:u32 }
const HYBRID_VERIFIED_MISS:f32 = -1.;
const HYBRID_INVALID:f32 = -2.;
fn hybrid_ray_valid(r:HybridRay)->bool {
    let a=bitcast<vec4u>(r.origin_min)&vec4u(0x7fffffffu);
    let b=bitcast<vec4u>(r.direction_max)&vec4u(0x7fffffffu);
    return all(a<vec4u(0x7f800000u)) && all(b<vec4u(0x7f800000u))
        && r.origin_min.w>=0. && r.direction_max.w>=r.origin_min.w
        && abs(dot(r.direction_max.xyz,r.direction_max.xyz)-1.)<=0.0002;
}

fn hybrid_normal(id:u32,face:u32,p:vec3f,rd:vec3f)->vec3f {
    let spheres=u32(proxies[0].x);
    var n:vec3f;
    if id<spheres {n=normalize(p-proxies[id+1u].xyz);}
    else {
        let base=1u+spheres+(id-spheres)*4u;
        if face!=0xffffffffu {
            let tile=proxy_terrain_tile(base);
            let j=ge_terrain_rel(tile,proxies[tile+2u].x)+3u*face;
            n=normalize(cross(proxies[j+1u].xyz-proxies[j].xyz,proxies[j+2u].xyz-proxies[j].xyz));
        } else {
            let inv=mat4x4f(proxies[base],proxies[base+1u],proxies[base+2u],proxies[base+3u]);
            let lp=(inv*vec4f(p,1.)).xyz;
            var axis=select(0u,1u,abs(lp.y)>abs(lp.x));
            if abs(lp.z)>abs(lp[axis]) {axis=2u;}
            var local=vec3f(0.);local[axis]=select(-1.,1.,lp[axis]>0.);
            n=normalize((transpose(inv)*vec4f(local,0.)).xyz);
        }
    }
    return select(n,-n,dot(n,rd)>0.);
}


fn hybrid_closest_candidate(ray:HybridRay)->HybridCandidate {
    let invalid=HybridCandidate(HYBRID_INVALID,0xffffffffu,0xffffffffu);
    hybrid_bad_source=false;
    if !hybrid_ray_valid(ray) {return invalid;}
    let words=arrayLength(&proxies);
    if words==0u {return invalid;}
    let h=proxies[0];
    let count=u32(h.x)+u32(h.y);
    let materials=u32(h.w);
    if materials>words || count>(words-materials)/3u {return invalid;}
    var primitive:u32;
    var face:u32;
    let t=proxy_walk_closest(ray.origin_min.xyz,ray.direction_max.xyz,
        ray.origin_min.w,ray.direction_max.w,&primitive,&face);
    if hybrid_bad_source {return invalid;}
    if t<0. {return HybridCandidate(HYBRID_VERIFIED_MISS,0xffffffffu,0xffffffffu);}
    return HybridCandidate(t,primitive,face);
}
