// Based on tinyNeDO, Copyright 2026 wrong-nebula, Apache-2.0.
// BVH accelerated GraphonEngine adaptation; balanced CPU-built BVH.
struct BakeParams {
    bmin: vec4<f32>,
    voxel_sz: vec4<f32>,
    res: u32,
    num_tris: u32,
    signed_field: u32,
    atlas_bricks: u32,
};
struct BvhNode {
    bmin: vec4<f32>,
    bmax: vec4<f32>,
    links: vec4<u32>, // left, right, triangle offset, count (0 for branch)
};
struct TriangleVertex { xyz: vec3f, source_id:u32 };
@group(0) @binding(0) var<uniform> bp: BakeParams;
@group(0) @binding(1) var<storage, read> tri_verts: array<TriangleVertex>;
@group(0) @binding(2) var sdf_out: texture_storage_3d<rgba16float, write>;
@group(0) @binding(3) var<storage, read> nodes: array<BvhNode>;
@group(0) @binding(4) var<storage, read> atlas_pages: array<u32>;

@group(0) @binding(5) var<storage, read_write> gi_pairs:array<u32>;
@group(0) @binding(6) var<storage, read> source_materials:array<u32>;
@group(0) @binding(7) var gi_materials:texture_storage_3d<r32uint, write>;
struct Sample { normal:vec3f, distance:f32, source:u32 };
fn nearest_segment(p:vec3f,a:vec3f,b:vec3f)->vec3f{
    let edge=b-a;
    return a+clamp(dot(p-a,edge)/dot(edge,edge),0.0,1.0)*edge;
}
// Project onto the triangle or its closest edge. No absolute denominator clamp:
// it would silently give wrong results on small but valid metric geometry.
fn closest_pt_tri(p:vec3f,a:vec3f,b:vec3f,c:vec3f)->vec3f {
    let n=cross(b-a,c-a);
    if dot(cross(b-a,p-a),n)>=0.0 && dot(cross(c-b,p-b),n)>=0.0 && dot(cross(a-c,p-c),n)>=0.0 {
        return p - n*(dot(p-a,n)/dot(n,n));
    }
    let g=nearest_segment(p,a,b); let h=nearest_segment(p,b,c); let j=nearest_segment(p,c,a);
    let dg=dot(p-g,p-g); let dh=dot(p-h,p-h); let dj=dot(p-j,p-j);
    if dg<=dh && dg<=dj {return g;} if dh<=dj {return h;} return j;
}
fn box_distance2(p:vec3<f32>, bmin:vec3<f32>, bmax:vec3<f32>)->f32 {
    let d=max(max(bmin-p,p-bmax),vec3<f32>(0.0));
    return dot(d,d);
}
// +X ray. The half-open projected edge ownership rule counts a triangulated
// planar face exactly once, including shared edges; independent of winding.
fn edge2(a:vec2f,b:vec2f)->f32{
    // Bound subtraction error symmetrically before assigning a nearly collinear
    // sample to the top-left owner. The GPU can contract either product into FMA.
    let magnitude=abs(a.x*b.y)+abs(a.y*b.x);
    if abs(a.x*b.y-a.y*b.x)<=0.00000048*magnitude {return 0.0;}
    if a.x>b.x || (a.x==b.x && a.y>b.y) {return -(b.x*a.y-b.y*a.x);}
    return a.x*b.y-a.y*b.x;
}
fn accepts_edge(e:f32,a:vec2f,b:vec2f)->bool{
    return e>0.0 || (e==0.0 && (b.y>a.y || (b.y==a.y && b.x<a.x)));
}
fn ray_triangle(p:vec3f,a:vec3f,b0:vec3f,c0:vec3f)->bool{
    let av=a-p;
    var bv=b0-p; var cv=c0-p;
    let orientation=edge2(b0.yz-a.yz,c0.yz-a.yz);
    if orientation==0.0 {return false;}
    if orientation<0.0 {let tmp=bv; bv=cv; cv=tmp;}
    let ea=edge2(bv.yz,cv.yz);let eb=edge2(cv.yz,av.yz);let ec=edge2(av.yz,bv.yz);
    return accepts_edge(ea,bv.yz,cv.yz) && accepts_edge(eb,cv.yz,av.yz)
        && accepts_edge(ec,av.yz,bv.yz) && ea*av.x+eb*bv.x+ec*cv.x>0.0;
}
fn physical_dim()->u32 {return select(bp.res,bp.atlas_bricks*10u,bp.atlas_bricks!=0u);}
fn at_voxel(gid:vec3u)->Sample {
    let unused=Sample(vec3f(0),0.0,0xffffffffu);
    var source=vec3<i32>(gid);
    if(bp.atlas_bricks==0u){
        if(any(gid>=vec3<u32>(bp.res)) ){return unused;}
    }else{
        let dim=bp.atlas_bricks*10u;
        if(any(gid>=vec3<u32>(dim)) ){return unused;}
        let tile=gid/10u;
        let page=tile.x+bp.atlas_bricks*(tile.y+bp.atlas_bricks*tile.z);
        if(page>=arrayLength(&atlas_pages) ){return unused;}
        let virtual_id=atlas_pages[page];
        let bricks_per_axis=bp.res/8u;
        let virtual_brick=vec3<u32>(virtual_id%bricks_per_axis,(virtual_id/bricks_per_axis)%bricks_per_axis,virtual_id/(bricks_per_axis*bricks_per_axis));
        source=vec3<i32>(virtual_brick*8u)+vec3<i32>(gid%10u)-vec3<i32>(1);
    }
    let virtual_voxel=clamp(source,vec3<i32>(0),vec3<i32>(i32(bp.res)-1));
    let p=bp.bmin.xyz+(vec3<f32>(virtual_voxel)+vec3<f32>(0.5))*bp.voxel_sz.xyz;
    var source_id=0xffffffffu;
    var best_d2=1e30;
    var best_q=vec3<f32>(0.0);
    var face_normal=vec3<f32>(0.0,1.0,0.0);
    var parity=0u;
    var stack:array<u32,64>;
    var depth=1u;
    stack[0]=0u;
    loop {
        if(depth==0u){break;}
        depth-=1u;
        let node=nodes[stack[depth]];
        let consider_nearest=box_distance2(p,node.bmin.xyz,node.bmax.xyz)<=best_d2;
        let consider_sign=bp.signed_field!=0u && node.bmax.x>=p.x && all(p.yz>=node.bmin.yz) && all(p.yz<=node.bmax.yz);
        if(!consider_nearest && !consider_sign){continue;}
        if(node.links.w!=0u) {
            for(var k=0u;k<node.links.w;k++) {
                let base=(node.links.z+k)*3u;
                let a=tri_verts[base].xyz;
                let b=tri_verts[base+1u].xyz;
                let c=tri_verts[base+2u].xyz;
                if(consider_nearest) {
                    let q=closest_pt_tri(p,a,b,c);
                    let d2=dot(p-q,p-q);
                    if(d2<best_d2 || (d2==best_d2 && tri_verts[base].source_id<source_id)) {
                        source_id=tri_verts[base].source_id;
                        best_d2=d2; best_q=q;
                        face_normal=normalize(cross(b-a,c-a));
                    }
                }
                if(consider_sign && ray_triangle(p,a,b,c)) {parity^=1u;}
            }
        } else {
            // Median split guarantees a depth <64 for any addressable triangle buffer.
            if(depth+2u>64u ){return unused;}
            let left=node.links.x;
            let right=node.links.y;
            let dl=box_distance2(p,nodes[left].bmin.xyz,nodes[left].bmax.xyz);
            let dr=box_distance2(p,nodes[right].bmin.xyz,nodes[right].bmax.xyz);
            if(dl<dr){stack[depth]=right; stack[depth+1u]=left;}
            else {stack[depth]=left;stack[depth+1u]=right;}
            depth+=2u;
        }
    }
    let inside=bp.signed_field!=0u && parity!=0u;
    let dist=sqrt(max(best_d2,0.0));
    var n=face_normal;
    if(dist>0.0) {
        let direction=(p-best_q)/dist;
        n=select(direction,-direction,inside);
    }
    return Sample(n,select(dist,-dist,inside),source_id);
}
@compute @workgroup_size(4,4,4)
fn bake_mesh_sdf(@builtin(global_invocation_id) gid:vec3u) {
    if any(gid>=vec3u(physical_dim())) {return;}
    let hit=at_voxel(gid);
    if hit.source!=0xffffffffu {textureStore(sdf_out,gid,vec4f(hit.normal,hit.distance));}
}
struct SamplePair { first:Sample, second:Sample };
fn bake_pair(gid:vec3u,dim:u32)->SamplePair {
    let a=at_voxel(gid);
    var b=Sample(vec3f(0),0.0,0xffffffffu);
    if gid.x+1u<dim {b=at_voxel(gid+vec3u(1,0,0));}
    let row_words=((dim*2u+255u)/256u)*64u;
    gi_pairs[(gid.z*dim+gid.y)*row_words+gid.x/2u]=pack2x16float(vec2f(a.distance,b.distance));
    return SamplePair(a,b);
}
@compute @workgroup_size(4,4,4)
fn bake_gi(@builtin(global_invocation_id) lane:vec3u){
    let gid=lane*vec3u(2,1,1); let dim=physical_dim();
    if any(gid>=vec3u(dim)) {return;} _=bake_pair(gid,dim);
}
fn write_material(gid:vec3u,hit:Sample){
    var id=0xffffffffu;
    if hit.source!=0xffffffffu {id=source_materials[hit.source];}
    textureStore(gi_materials,gid,vec4u(id,0u,0u,0u));
}
@compute @workgroup_size(4,4,4)
fn bake_gi_material(@builtin(global_invocation_id) lane:vec3u){
    let gid=lane*vec3u(2,1,1); let dim=physical_dim();
    if any(gid>=vec3u(dim)) {return;}
    let pair=bake_pair(gid,dim);
    write_material(gid,pair.first);
    if gid.x+1u<dim {write_material(gid+vec3u(1,0,0),pair.second);}
}
