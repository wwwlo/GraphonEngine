// Bindings 0..6 baseline compute. No R16Float storage-texture capability required.
@group(0) @binding(0) var<storage,read> proxies:array<vec4f>;
@group(0) @binding(1) var<storage,read> clip_cells:array<vec4i>;
@group(0) @binding(2) var<storage,read> clip_jobs:array<vec4i>;
@group(0) @binding(3) var<storage,read_write> clip_staging:array<u32>;
@group(0) @binding(4) var<storage,read_write> clip_written:array<vec4u>;
@group(0) @binding(5) var<storage,read> clip_epoch:array<u32>;
struct ClipSourceParams { width:f32, band:f32, mask:u32, base:u32 };
@group(0) @binding(6) var<uniform> src:ClipSourceParams;
const NO_TILE=0xffffffffu;
const NO_SAMPLE=65504.0;
const BUDGET_SAMPLE=65472.0;
const PRECISION_SAMPLE=65440.0;
// Reject the whole texel (never publish a plausible distance) if refinement exceeds either cap.
const NODE_CAP=144u;
const FACE_CAP=128u;
fn clip_header(c:vec2i)->u32 {
    var v=u32(c.x)*0x9e3779b1u ^ u32(c.y)*0x85ebca77u;
    v=(v ^ (v>>16u))*0x7feb352du;let first=v ^ (v>>15u);
    for(var i=0u;i<16u;i++){
        let e=clip_cells[(first+i)&src.mask];if e.w==0{return NO_TILE;}
        if all(e.xy==c){return src.base+u32(e.z);}
    }
    return NO_TILE;
}
struct ClipWalkResult{col:GeTerrainColumn,d2:f32,nodes:u32,faces:u32,failure:f32};
// Compute a witness direction, then certify it against *all three vertices*. For every unit
// axis u, min_i(dot(p-v_i,u)) <= distance(p,triangle) by convexity/Cauchy-Schwarz, even
// if roundoff chose the wrong Voronoi region/nearest point. A badly conditioned direction
// only reduces clearance. The sampling contract subtracts f32 and R16 rounding error.
fn clip_edge_vector(pa:vec3f,e:vec3f)->vec3f{
    return pa-e*clamp(dot(pa,e)/max(dot(e,e),1e-30),0.,1.);
}
fn clip_certified_d2(p:vec3f,t:GeTerrainTri)->f32{
    let ab=t.b-t.a;let bc=t.c-t.b;let ca=t.a-t.c;let n=cross(ab,t.c-t.a);
    let pa=p-t.a;let pb=p-t.b;let pc=p-t.c;
    var u=n*select(-1.,1.,dot(n,pa)>=0.);
    if min(dot(cross(ab,pa),n),min(dot(cross(bc,pb),n),dot(cross(ca,pc),n)))<0. {
        let v0=clip_edge_vector(pa,ab);let v1=clip_edge_vector(pb,bc);let v2=clip_edge_vector(pc,ca);
        u=select(v1,v0,dot(v0,v0)<=dot(v1,v1));u=select(v2,u,dot(u,u)<=dot(v2,v2));
    }
    let uu=dot(u,u);if !(uu>1e-30){return 0.;}
    u=u*inverseSqrt(uu);
    let dist=max(0.,min(dot(pa,u),min(dot(pb,u),dot(pc,u))));return dist*dist;
}
fn clip_measure_tile(tile:u32,pos:vec3f,center:bool,previous:ClipWalkResult)->ClipWalkResult{
    var out=previous;
    if !terrain_header_valid(tile){out.failure=NO_SAMPLE;return out;}
    let tree=ge_micro_tree(tile,true); // shared core = all owners, not just first owner's tree
    var w=GeWalk(0u,0u,0u,-1.);
    loop {
        if w.node==NO_TILE{break;}
        out.nodes++;if out.nodes>NODE_CAP{out.failure=BUDGET_SAMPLE;return out;}
        var first=0u;var count=tree.faces;
        if tree.nodes!=0u{
            let at=tree.base+2u*w.node;let lo=proxies[at];let hi=proxies[at+1u];
            let diff=max(max(lo.xyz-pos,pos-hi.xyz),vec3f(0.));
            if dot(diff,diff)>out.d2 && !(center && all(pos.xz>=lo.xz)&&all(pos.xz<=hi.xz)){
                ge_micro_next(&w);continue;
            }
            if hi.w==0.{
                let left=w.node*2u+1u;let right=left+1u;
                let q=ge_micro_point(pos,false);
                let dl=ge_micro_node_metric(tree,left,q);let dr=ge_micro_node_metric(tree,right,q);
                w.mask|=1u<<w.depth;w.node=select(right,left,dl<=dr);w.depth++;continue;
            }
            first=u32(lo.w);count=u32(hi.w);
        }
        for(var i=first;i<first+count;i++){
            out.faces++;if out.faces>FACE_CAP{out.failure=BUDGET_SAMPLE;return out;}
            let tri=ge_terrain_tri(tile,tree.refs,i);
            let e=tri.b-tri.a;let f=tri.c-tri.a;let n=cross(e,f);let norm=max(dot(e,e),dot(f,f));
            // An ill-conditioned candidate must not produce an unsafe clearance estimate.
            if dot(n,n)<=1e-10*norm*norm {out.failure=PRECISION_SAMPLE;return out;}
            let d=clip_certified_d2(pos,tri);
            if !(d>=0.) {out.failure=PRECISION_SAMPLE;return out;}
            out.d2=min(out.d2,d);
            if center {out.col=ge_terrain_add_height(out.col,pos.xz,tri);if out.col.ambiguous{out.failure=NO_SAMPLE;return out;}}
        }
        if tree.nodes==0u{break;} ge_micro_next(&w);
    }
    return out;
}
fn clip_value(pos:vec3f)->f32{
    let cell=vec2i(floor(pos.xz/src.width));let middle=clip_header(cell);
    if middle==NO_TILE || !terrain_header_valid(middle) || !ge_terrain_owns(middle,pos.xz){return NO_SAMPLE;}
    var r=ClipWalkResult(GeTerrainColumn(0.,-3.402823e38,0u,false,false),src.band*src.band,0u,0u,0.);
    r=clip_measure_tile(middle,pos,true,r);
    if r.failure!=0.{return r.failure;}if !r.col.seen{return NO_SAMPLE;}
    // Only cells touching the (shrinking) query ball can contain a nearer triangle.
    // Tile cores partition all actual triangles; a tile's own-only BVH would be insufficient.
    let radius=sqrt(r.d2);
    let lo=vec2i(floor((pos.xz-radius)/src.width));let hi=vec2i(floor((pos.xz+radius)/src.width));
    for(var z=lo.y;z<=hi.y;z++){for(var x=lo.x;x<=hi.x;x++){
        let c=vec2i(x,z);if all(c==cell){continue;} let a=vec2f(c)*src.width;
        let delta=max(max(a-pos.xz,pos.xz-(a+src.width)),vec2f(0.));
        if dot(delta,delta)>r.d2{continue;}
        let tile=clip_header(c);if tile==NO_TILE{continue;}
        r=clip_measure_tile(tile,pos,false,r);if r.failure!=0.{return r.failure;}
    }}
    let d=sqrt(max(r.d2,0.));return select(d,-d,pos.y<r.col.h);
}
// IEEE-754 binary32 to binary16 round-to-nearest-even using baseline integer ALU.
// Inputs are finite: +/-band or NO_SAMPLE; this avoids the optional Naga f16 builtin.
fn clip_half(v:f32)->u32 {
    let a=bitcast<u32>(v);let sign=(a>>16u)&32768u;let bits=a&0x7fffffffu;
    let e=bits>>23u;
    if e<102u{return sign;}
    if e<113u{
        let m=(bits&0x7fffffu)|0x800000u;let s=126u-e;let hi=m>>s;
        let rem=m&((1u<<s)-1u);let half=1u<<(s-1u);
        return sign|(hi+u32(rem>half||(rem==half&&(hi&1u)!=0u)));
    }
    return sign|((bits-0x38000000u+0xfffu+((bits>>13u)&1u))>>13u);
}
@compute @workgroup_size(4,4,4)
fn clip_build(@builtin(global_invocation_id) id:vec3u){
    let j=id.z>>3u;let job=clip_jobs[j];let l=u32(job.w);
    let local=vec3u(id.x*2u,id.y,id.z&7u);
    let step=f32(1u<<l)*0.25;
    let p=(vec3f(job.xyz*8+vec3i(local))+0.5)*step;
    let a=clip_value(p);let b=clip_value(p+vec3f(step,0.,0.));
    // 256-byte pitch × 8 rows × 8 slices. Use integer IEEE round-to-nearest-even,
    // not enabling shader-f16 or storage-image features.
    clip_staging[j*4096u+(local.z*8u+local.y)*64u+id.x]=clip_half(a)|(clip_half(b)<<16u);
    if all(local==vec3u(0)){
        let w=vec3u(job.xyz)&vec3u(15);let i=l*4096u+w.x+16u*(w.y+16u*w.z);
        clip_written[i]=vec4u(bitcast<vec3u>(job.xyz),clip_epoch[i]);
    }
}
