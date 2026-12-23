// One toroidal world-space cascade. Exact candidate segments only; no interpolation.
#import "proxy_shading.wgsl"
const WS_SIDE = 16u;
const WS_LIMIT = 8u;
const WS_WIDTH = 2.0;
const WS_NONE = 0xffffffffu;
struct WsCell {
    tag: vec4i,            // signed world cell XYZ, scene generation
    info: vec4u,           // candidate count, donor ID, sun blocker witness, earliest possible box
    ids: array<u32,8>,
    normal: vec4f,
    radiance: vec4f,       // donor emission + ambient on its flat face, excludes direct light
}
struct WsTable { header: vec4u, cells: array<WsCell> }
fn ws_cell(p: vec3f) -> vec3i { return vec3i(floor(p / WS_WIDTH)); }
fn ws_min() -> vec3i { return ws_cell(frame.camera_pos.xyz) - vec3i(8); }
fn ws_in_window(c: vec3i) -> bool {
    let d = c - ws_min();
    return all(d >= vec3i(0)) && all(d < vec3i(16));
}
fn ws_slot(c: vec3i) -> u32 {
    let q = bitcast<vec3u>(c) & vec3u(WS_SIDE-1u);
    return q.x + 16u*(q.y + 16u*q.z);
}
// Same primitive and inside-box convention as the production Proxy walk.
fn ws_intersect(id:u32, ro:vec3f, rd:vec3f) -> f32 {
    return ws_intersect_bounded(id,ro,rd,1e30);
}
fn ws_intersect_bounded(id:u32, ro:vec3f, rd:vec3f, cutoff:f32) -> f32 {
    let ns = u32(proxies[0].x);
    if id < ns {
        let s = proxies[1u+id]; let oc=ro-s.xyz; let b=dot(oc,rd);
        let c=dot(oc,oc)-s.w*s.w; let disc=b*b-c;
        if disc>=0.0 { let t=-b-sqrt(disc); if t>0.01 {return t;} }
        return -1.0;
    }
    let base=1u+ns+(id-ns)*4u;
    let tile=proxy_terrain_tile(base);
    if tile!=0u {return terrain_trace(tile,ro,rd,0.01,cutoff);}
    let inv=mat4x4f(proxies[base],proxies[base+1u],proxies[base+2u],proxies[base+3u]);
    let lo=(inv*vec4f(ro,1.0)).xyz; let ld=(inv*vec4f(rd,0.0)).xyz;
    let v=proxy_box_interval(lo,ld);
    if v.y>=max(v.x,0.01) {return max(v.x,0.01);}
    return -1.0;
}
fn ws_trace_cell(cell:WsCell, ro:vec3f, rd:vec3f, cutoff:f32)->ProxyHit {
    var hit:ProxyHit;
    var tied=false;
    // In a median-ordered prefix no later primitive can beat the first box
    // at t=0.01 (spheres require t>0.01). SAH stores a different tie rank.
    let prefix = cell.info.x > WS_LIMIT;
    if prefix && PROXY_MEDIAN_RANKS {return hit;}
    for(var i=0u;i<min(cell.info.x,WS_LIMIT);i++){
        let id=cell.ids[i]; let t=ws_intersect_bounded(id,ro,rd,cutoff);
        if t<=0.0 || t>cutoff {continue;}
        if !PROXY_MEDIAN_RANKS && t==0.01 {
            hit.t=t; hit.id=id; tied=false; break;
        }
        if prefix {continue;}
        if hit.t<=0.0 || t<hit.t {hit.t=t; hit.id=id; tied=false;}
        else if t==hit.t {tied=true;}
    }
    if prefix && hit.t<=0.0 && cell.info.w!=WS_NONE {
        // The earliest possibly overlapping box follows only spheres or
        // boxes proven disjoint. A box at the Proxy near clamp is unbeatable.
        if cutoff>=0.01 && ws_intersect_bounded(cell.info.w,ro,rd,cutoff)==0.01 {hit.t=0.01; hit.id=cell.info.w;}
    }
    let p=ro+rd*hit.t;
    let local=p-vec3f(cell.tag.xyz)*WS_WIDTH;
    // The entire ray prefix must be in the convex cell; reject its boundary and unresolved ties.
    if hit.t<=0.0 || tied || any(local<vec3f(0.001)) || any(local>vec3f(WS_WIDTH-0.001)) {
        hit.t=-1.0; return hit;
    }
    let mat=proxy_material(hit.id);
    hit.n=proxy_hit_normal(hit.id,p,rd); hit.albedo=mat.albedo_metal.rgb; hit.emissive=mat.emissive.rgb;
    return hit;
}
fn ws_reuse_radiance(cell:WsCell, hit:ProxyHit, pos:vec3f)->bool {
    if cell.info.y!=hit.id || !all(hit.n==cell.normal.xyz) {return false;}
    // No receiver-integrated irradiance here. The selected ray has already hit
    // this exact flat material. Prove the omitted direct terms are zero.
    for(var j=0u;j<u32(frame.params.w+0.5);j++){
        let l=point_lights[j].pos_radius;
        if distance(pos,l.xyz)<l.w {return false;}
    }
    if frame.sun_dir.w<=0.0 {return true;}
    let sun=normalize(frame.sun_dir.xyz);
    if dot(hit.n,sun)<=0.0 {return true;}
    if cell.info.z==WS_NONE {return false;}
    return ws_intersect(cell.info.z,pos + hit.n * 0.01,sun)>0.0;
}
