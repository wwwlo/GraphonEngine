// Static material patch slots, dynamically welded by current physical IDs.
struct Params {
    slots: u32, groups: u32, member_base: u32, row_base: u32,
    link_base: u32, pad0: u32, pad1: u32, pad2: u32,
};
struct Binding { owner: vec4<u32>, weights: vec4<f32>, offset: vec4<f32> };
struct Frame { normal: vec4<f32>, tangent: vec4<f32>, bitangent: vec4<f32> };
@group(0) @binding(0) var<uniform> cfg: Params;
@group(0) @binding(1) var<storage, read> graph: array<u32>;
@group(0) @binding(2) var<storage, read> bindings: array<Binding>;
@group(0) @binding(3) var<storage, read> physical_faces: array<vec4<u32>>;
@group(0) @binding(4) var<storage, read_write> roots: array<u32>;
@group(0) @binding(5) var<storage, read> physical_pos: array<vec4<f32>>;
@group(0) @binding(6) var<storage, read_write> current: array<vec4<f32>>;
@group(0) @binding(7) var<storage, read> uv: array<vec2<f32>>;
@group(0) @binding(8) var<storage, read_write> frames: array<Frame>;
@group(0) @binding(9) var<storage, read_write> normals: array<vec4<f32>>;
@group(0) @binding(10) var<storage, read_write> tangents: array<vec4<f32>>;
@group(0) @binding(11) var<storage, read> anim: array<vec4<f32>>;
const NONE: u32=0xffffffffu;
fn root(slot:u32)->u32 {
    var r=slot;
    loop {
        let p=roots[r];
        if(p==r){return r;}
        r=p;
    }
    return r;
}
fn matches(a:vec4<u32>,b:vec4<u32>,pair:u32)->bool {
    if(pair==NONE){return true;}
    return a[pair/4u]==b[pair%4u];
}
@compute @workgroup_size(64)
fn weld(@builtin(global_invocation_id) gid:vec3<u32>){
    let g=gid.x;
    if(g>=cfg.groups){return;}
    let begin=graph[g];let end=graph[g+1u];
    // Exactly one invocation owns all slots of this authored visual vertex.
    for(var k=begin;k<end;k++){let v=graph[cfg.member_base+k];roots[v]=v;}
    for(var k=begin;k<end;k++){
        let v=graph[cfg.member_base+k];
        let f=physical_faces[bindings[v].owner.x];
        if(f.w!=0u){continue;}
        for(var l=graph[cfg.row_base+v];l<graph[cfg.row_base+v+1u];l++){
            let at=cfg.link_base+l*4u;
            let w=graph[at];
            let h=physical_faces[bindings[w].owner.x];
            if(h.w!=0u || !matches(f,h,graph[at+1u]) || !matches(f,h,graph[at+2u])){continue;}
            let a=root(v);let b=root(w);
            if(a!=b){roots[max(a,b)]=min(a,b);}
        }
    }
    for(var k=begin;k<end;k++){let v=graph[cfg.member_base+k];roots[v]=root(v);}
}
fn unit(v:vec3<f32>,fallback:vec3<f32>)->vec3<f32>{
    let d=dot(v,v);
    if(d<=1e-20){return fallback;}
    return v*inverseSqrt(d);
}
fn visual_pos(i:u32)->vec3<f32>{
    let p=physical_pos[i].xyz;
    let a=anim[i];
    if(a.w>0. && a.w<1.){return mix(p,a.xyz,a.w);}
    return p;
}
@compute @workgroup_size(64)
fn reconstruct(@builtin(global_invocation_id) gid:vec3<u32>){
    let i=gid.x;
    if(i>=cfg.slots){return;}
    let b=bindings[roots[i]];
    let f=physical_faces[b.owner.x];
    let a=visual_pos(f.x);
    if(f.w!=0u){current[i]=vec4<f32>(a,1.);return;}
    let c=visual_pos(f.y);
    let d=visual_pos(f.z);
    let t=unit(c-a,vec3<f32>(1.,0.,0.));
    var n=unit(cross(c-a,d-a),vec3<f32>(0.,1.,0.));
    var bt=cross(n,t);
    if(dot(bt,bt)<=1e-20){
        let axis=select(vec3<f32>(0.,0.,1.),vec3<f32>(0.,1.,0.),abs(t.y)<0.95);
        bt=unit(cross(axis,t),vec3<f32>(0.,0.,1.));
        n=unit(cross(t,bt),n);
    }else{bt=normalize(bt);}
    let p=b.weights.x*a+b.weights.y*c+(b.weights.z+b.weights.w)*d
        +b.offset.x*t+b.offset.y*bt+b.offset.z*n;
    current[i]=vec4<f32>(p,1.);
}
@compute @workgroup_size(64)
fn face_frames(@builtin(global_invocation_id) gid:vec3<u32>){
    let i=gid.x;
    if(i>=cfg.slots/3u){return;}
    let v=i*3u;
    let e1=current[v+1u].xyz-current[v].xyz;
    let e2=current[v+2u].xyz-current[v].xyz;
    let n=unit(cross(e1,e2),vec3<f32>(0.));
    let du=uv[v+1u]-uv[v];let dv=uv[v+2u]-uv[v];
    let det=du.x*dv.y-du.y*dv.x;
    var t=vec3<f32>(0.);var bt=vec3<f32>(0.);
    if(abs(det)>1e-10 && dot(n,n)>0.){
        t=unit((e1*dv.y-e2*du.y)/det,vec3<f32>(0.));
        bt=unit((e2*du.x-e1*dv.x)/det,vec3<f32>(0.));
    }
    frames[i]=Frame(vec4<f32>(n,0.),vec4<f32>(t,0.),vec4<f32>(bt,0.));
}
@compute @workgroup_size(64)
fn smooth_frames(@builtin(global_invocation_id) gid:vec3<u32>){
    let g=gid.x;
    if(g>=cfg.groups){return;}
    let begin=graph[g];let end=graph[g+1u];
    for(var k=begin;k<end;k++){
        let v=graph[cfg.member_base+k];
        if(roots[v]!=v){continue;}
        var n=vec3<f32>(0.);var t=vec3<f32>(0.);var bt=vec3<f32>(0.);
        for(var j=begin;j<end;j++){
            let w=graph[cfg.member_base+j];
            if(roots[w]==v){
                let f=frames[w/3u];
                n+=f.normal.xyz;t+=f.tangent.xyz;bt+=f.bitangent.xyz;
            }
        }
        n=unit(n,vec3<f32>(0.,1.,0.));t-=n*dot(n,t);
        if(dot(t,t)<=1e-20){
            let axis=select(vec3<f32>(1.,0.,0.),vec3<f32>(0.,1.,0.),abs(n.y)<0.95);
            t=cross(axis,n);
        }
        t=unit(t,vec3<f32>(1.,0.,0.));
        let hand=select(1.,-1.,dot(bt,bt)>0. && dot(cross(n,t),bt)<0.);
        for(var j=begin;j<end;j++){
            let w=graph[cfg.member_base+j];
            if(roots[w]==v){normals[w]=vec4<f32>(n,0.);tangents[w]=vec4<f32>(t,hand);}
        }
    }
}
