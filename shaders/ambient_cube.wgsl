// Shared world-space clipmap geometry and six-axis irradiance basis.
// Axis convention: +X, -X, +Y, -Y, +Z, -Z. Faces store E / pi, not per-ray radiance.
#import "proxy_shading.wgsl"
const AC_STRIDE_LEVEL = 512u;
const AC_CANDIDATES = 8u;
const AC_PASSES = 4u;
const AC_PLACEMENT_CLEARANCE = 0.011;
override GE_HYBRID_AMBIENT:bool = false;
#import "ambient_cube_policy.wgsl"
struct AcProbe {
    tag: vec4i,               // absolute world lattice coordinate, geometry+lighting generation
    flags: vec4u,             // octants (low 8), relocation (bits 8..10); candidate count, inside/unsafe, integration passes
    ids: array<u32, 8>,       // all primitives touching the 2*step support when count <= 8
    face: array<vec4f, 6>,    // linear diffuse E/pi (RGB); padding in w
}
struct AcTable { header: vec4u, probes: array<AcProbe> }
// Stable source texel for the centre of an integer GI pixel at arbitrary
// render scale. The full and reduced dimensions need not divide evenly.
fn ac_depth_texel(pixel:vec2u,lattice:vec2u,full:vec2u)->vec2i {
    return vec2i(min((2u*pixel+1u)*full/(2u*max(lattice,vec2u(1))),full-1u));
}
fn ac_step(level: u32) -> f32 { return f32(1u << level); }
fn ac_lo(level: u32) -> vec3i {
    return vec3i(floor(frame.camera_pos.xyz / ac_step(level))) - vec3i(4);
}
fn ac_slot(cell: vec3i, level: u32) -> u32 {
    let q = bitcast<vec3u>(cell) & vec3u(7);
    return level*AC_STRIDE_LEVEL + q.x + 8u*q.y + 64u*q.z;
}
fn ac_center(cell: vec3i, step: f32) -> vec3f { return (vec3f(cell)+0.5)*step; }
// Anchors and interpolation weights stay on the world grid. Only the ray origin moves.
fn ac_position(anchor:vec3f,step:f32,choice:u32)->vec3f {
    if !GE_HYBRID_RAY || choice==0u {return anchor;}
    let offsets=array<vec3f,7>(vec3f(0),vec3f(0,1,0),vec3f(0,-1,0),
        vec3f(1,0,0),vec3f(-1,0,0),vec3f(0,0,1),vec3f(0,0,-1));
    return anchor+offsets[min(choice,6u)]*(0.375*step);
}
fn ac_octant(v: vec3f) -> u32 {
    return u32(v.x>=0.0) + 2u*u32(v.y>=0.0) + 4u*u32(v.z>=0.0);
}
fn ac_corner(i:u32) -> vec3u {return vec3u(i&1u,(i>>1u)&1u,(i>>2u)&1u);}
fn ac_inv(id:u32, ns:u32) -> mat4x4f {
    let i=1u+ns+(id-ns)*4u;
    return mat4x4f(proxies[i],proxies[i+1u],proxies[i+2u],proxies[i+3u]);
}
// Test the complete finite segment, without the 1 cm near clamp of shading rays.
// It starts at an independently verified unoccupied probe and ends just before the receiver.
fn ac_blocks(id:u32, origin:vec3f, delta:vec3f, receiver_n:vec3f) -> bool {
    let ns=u32(proxies[0].x);
    let extent=length(delta);
    if extent==0. || (!GE_HYBRID_RAY && extent<=0.00001) {return false;}
    let far=select(max(0.0,1.0-0.0001/extent),bitcast<f32>(0x3f7fffffu),GE_HYBRID_RAY);
    if id<ns {
        let s=proxies[1u+id];
        let u=clamp(dot(s.xyz-origin,delta)/dot(delta,delta),0.0,far);
        let d=origin+u*delta-s.xyz;
        return dot(d,d)<=s.w*s.w;
    }
    let slot=1u+ns+(id-ns)*4u; let tile=proxy_terrain_tile(slot);
    if tile!=0u {
        // No OBB entering-face exemption: terrain has its actual thin surfaces.
        let tmax=select(far*extent,bitcast<f32>(bitcast<u32>(extent)-1u),GE_HYBRID_RAY);
        return ac_segment_tile(tile,origin,delta/extent,tmax);
    }
    let inv=ac_inv(id,ns);
    let local=(inv*vec4f(origin,1)).xyz;
    let rd=(inv*vec4f(delta,0)).xyz;
    let iv=proxy_box_interval(local,rd);
    if iv.x>far || iv.y<max(0.0,iv.x) {return false;}
    // Depth reconstruction can end just inside the receiver itself. Exempt
    // only the ENTERING face if its outward normal matches the raster sample,
    // the endpoint is on that face, and the travelled penetration is tiny.
    // The opposite face of a thin wall never qualifies. Cap by its thickness.
    if iv.x>0.0 && (1.0-iv.x)*extent<0.003 && (!GE_HYBRID_RAY || iv.y>=1.0) {
        let at=local+rd*iv.x;let a=abs(at);
        var axis=select(0u,1u,a.y>a.x);
        if a.z>a[axis] {axis=2u;}
        var unit=vec3f(0);unit[axis]=sign(at[axis]);
        let gradient=(transpose(inv)*vec4f(unit,0)).xyz;
        let g=length(gradient);let face_n=gradient/max(g,1e-20);
        let normal_depth=abs(dot(delta*(1.0-iv.x),face_n));
        if dot(face_n,receiver_n)>0.8 && normal_depth<min(0.00025,0.1/max(g,1e-20)) {return false;}
    }
    return true;
}
fn ac_eval(p:AcProbe,n:vec3f) -> vec3f {
    let w=n*n;
    return w.x*p.face[u32(n.x<0.0)].rgb + w.y*p.face[2u+u32(n.y<0.0)].rgb
        + w.z*p.face[4u+u32(n.z<0.0)].rgb;
}
