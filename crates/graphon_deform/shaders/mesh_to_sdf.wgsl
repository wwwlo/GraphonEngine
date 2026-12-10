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
@group(0) @binding(0) var<uniform> bp: BakeParams;
@group(0) @binding(1) var<storage, read> tri_verts: array<vec4<f32>>;
@group(0) @binding(2) var sdf_out: texture_storage_3d<rgba16float, write>;
@group(0) @binding(3) var<storage, read> nodes: array<BvhNode>;
@group(0) @binding(4) var<storage, read> atlas_pages: array<u32>;

fn closest_pt_tri(p: vec3<f32>, a: vec3<f32>, b: vec3<f32>, c: vec3<f32>) -> vec3<f32> {
    let ab=b-a; let ac=c-a; let ap=p-a;
    let d1=dot(ab,ap); let d2=dot(ac,ap);
    if(d1<=0.0 && d2<=0.0) {return a;}
    let vbp=p-b; let d3=dot(ab,vbp); let d4=dot(ac,vbp);
    if(d3>=0.0 && d4<=d3) {return b;}
    let vc=d1*d4-d3*d2;
    if(vc<=0.0 && d1>=0.0 && d3<=0.0) {return a+(d1/max(d1-d3,1e-12))*ab;}
    let cp=p-c; let d5=dot(ab,cp); let d6=dot(ac,cp);
    if(d6>=0.0 && d5<=d6) {return c;}
    let vb=d5*d2-d1*d6;
    if(vb<=0.0 && d2>=0.0 && d6<=0.0) {return a+(d2/max(d2-d6,1e-12))*ac;}
    let va=d3*d6-d5*d4;
    if(va<=0.0 && (d4-d3)>=0.0 && (d5-d6)>=0.0) {
        return b+((d4-d3)/max((d4-d3)+(d5-d6),1e-12))*(c-b);
    }
    let denom=1.0/max(va+vb+vc,1e-12);
    return a+ab*(vb*denom)+ac*(vc*denom);
}
fn box_distance2(p:vec3<f32>, bmin:vec3<f32>, bmax:vec3<f32>)->f32 {
    let d=max(max(bmin-p,p-bmax),vec3<f32>(0.0));
    return dot(d,d);
}
fn ray_box(p:vec3<f32>,dir:vec3<f32>,bmin:vec3<f32>,bmax:vec3<f32>)->bool {
    var near=-1e30;
    var far=1e30;
    for(var axis=0u;axis<3u;axis++) {
        let d=dir[axis];
        if(abs(d)<1e-9) {
            if(p[axis]<bmin[axis] || p[axis]>bmax[axis]) {return false;}
        } else {
            let a=(bmin[axis]-p[axis])/d;
            let b=(bmax[axis]-p[axis])/d;
            near=max(near,min(a,b));
            far=min(far,max(a,b));
        }
    }
    return far>=max(near,0.0);
}
fn ray_triangle(p:vec3<f32>,dir:vec3<f32>,a:vec3<f32>,b:vec3<f32>,c:vec3<f32>)->bool {
    let e1=b-a; let e2=c-a;
    let h=cross(dir,e2); let det=dot(e1,h);
    if(abs(det)<1e-9) {return false;}
    let inv=1.0/det; let s=p-a;
    let u=dot(s,h)*inv;
    if(u<0.0 || u>1.0) {return false;}
    let q=cross(s,e1);
    let v=dot(dir,q)*inv;
    if(v<0.0 || u+v>1.0) {return false;}
    return dot(e2,q)*inv>1e-6;
}
@compute @workgroup_size(4,4,4)
fn bake_mesh_sdf(@builtin(global_invocation_id) gid:vec3<u32>) {
    var source=vec3<i32>(gid);
    if(bp.atlas_bricks==0u){
        if(any(gid>=vec3<u32>(bp.res))){return;}
    }else{
        let dim=bp.atlas_bricks*10u;
        if(any(gid>=vec3<u32>(dim))){return;}
        let tile=gid/10u;
        let page=tile.x+bp.atlas_bricks*(tile.y+bp.atlas_bricks*tile.z);
        if(page>=arrayLength(&atlas_pages)){return;}
        let virtual_id=atlas_pages[page];
        let bricks_per_axis=bp.res/8u;
        let virtual_brick=vec3<u32>(virtual_id%bricks_per_axis,(virtual_id/bricks_per_axis)%bricks_per_axis,virtual_id/(bricks_per_axis*bricks_per_axis));
        source=vec3<i32>(virtual_brick*8u)+vec3<i32>(gid%10u)-vec3<i32>(1);
    }
    let virtual_voxel=clamp(source,vec3<i32>(0),vec3<i32>(i32(bp.res)-1));
    let p=bp.bmin.xyz+(vec3<f32>(virtual_voxel)+vec3<f32>(0.5))*bp.voxel_sz.xyz;
    let ray=normalize(vec3<f32>(1.0,0.371,0.197));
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
        let consider_sign=bp.signed_field!=0u && ray_box(p,ray,node.bmin.xyz,node.bmax.xyz);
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
                    if(d2<best_d2) {
                        best_d2=d2; best_q=q;
                        face_normal=normalize(cross(b-a,c-a));
                    }
                }
                if(consider_sign && ray_triangle(p,ray,a,b,c)) {parity^=1u;}
            }
        } else {
            // Median split guarantees a depth <64 for any addressable triangle buffer.
            if(depth+2u>64u){return;}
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
    if(dist>1e-5) {
        let direction=(p-best_q)/dist;
        n=select(direction,-direction,inside);
    }
    textureStore(sdf_out,vec3<i32>(gid),vec4<f32>(n,select(dist,-dist,inside)));
}
