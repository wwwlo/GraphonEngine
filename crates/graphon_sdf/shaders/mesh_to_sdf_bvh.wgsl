// Accelerated bake entry point, concatenated with mesh_to_sdf.wgsl.
// Median-split triangle BVH avoids brute-force voxel * triangle traversal.
// Distance uses closest-point pruning; signed interior uses parity-ray BVH.
struct BvhNode {
    low:vec4<f32>,
    high:vec4<f32>,
    links:vec4<u32>,
};
@group(0) @binding(3) var<storage,read> bvh_nodes:array<BvhNode>;
@group(0) @binding(4) var<storage,read> bvh_indices:array<u32>;

fn box_distance2(p:vec3<f32>,node:BvhNode)->f32 {
    let v=max(max(node.low.xyz-p,p-node.high.xyz),vec3<f32>(0.0));
    return dot(v,v);
}
fn ray_box(origin:vec3<f32>,direction:vec3<f32>,node:BvhNode)->bool {
    let inv=vec3<f32>(1.0)/direction;
    let a=(node.low.xyz-origin)*inv;
    let b=(node.high.xyz-origin)*inv;
    let lo=min(a,b);let hi=max(a,b);
    let enter=max(lo.x,max(lo.y,lo.z));
    let exit=min(hi.x,min(hi.y,hi.z));
    return exit>=max(enter,0.0);
}
fn ray_triangle(origin:vec3<f32>,dir:vec3<f32>,
    a:vec3<f32>,b:vec3<f32>,c:vec3<f32>)->bool {
    let e1=b-a;let e2=c-a;
    let h=cross(dir,e2);
    let det=dot(e1,h);
    if abs(det)<1e-9{return false;}
    let inv=1.0/det;
    let s=origin-a;
    let u=dot(s,h)*inv;
    if u<0.0||u>1.0{return false;}
    let q=cross(s,e1);
    let v=dot(dir,q)*inv;
    if v<0.0||u+v>1.0{return false;}
    let t=dot(e2,q)*inv;
    return t>1e-6;
}

@compute @workgroup_size(4,4,4)
fn bake_mesh_sdf_bvh(@builtin(global_invocation_id) gid:vec3<u32>) {
    if any(gid>=vec3<u32>(bp.res)) {return;}
    let p=bp.bmin.xyz+(vec3<f32>(gid)+vec3<f32>(0.5))*bp.voxel_sz.xyz;
    var best_d2=1e30;
    var closest=vec3<f32>(0.0);
    var face_normal=vec3<f32>(0.0,1.0,0.0);
    var stack:array<u32,64>;
    var depth:u32=1u;
    stack[0]=0u;
    loop {
        if depth==0u {break;}
        depth-=1u;
        let node=bvh_nodes[stack[depth]];
        if box_distance2(p,node)>best_d2 {continue;}
        if node.links.w!=0u {
            for(var i=0u;i<node.links.w;i++){
                let ti=bvh_indices[node.links.z+i];
                let base=ti*3u;
                let a=tri_verts[base].xyz;
                let b=tri_verts[base+1u].xyz;
                let c=tri_verts[base+2u].xyz;
                let q=closest_pt_tri(p,a,b,c);
                let d=p-q;
                let d2=dot(d,d);
                if d2<best_d2 {
                    best_d2=d2;
                    closest=q;
                    let normal=cross(b-a,c-a);
                    if dot(normal,normal)>1e-18 {face_normal=normalize(normal);}
                }
            }
        } else {
            let left=node.links.x;
            let right=node.links.y;
            let dl=box_distance2(p,bvh_nodes[left]);
            let dr=box_distance2(p,bvh_nodes[right]);
            // Near-first traversal; BVH is balanced so stack <= 33 for u32 indices.
            if dl<dr {
                if dr<=best_d2 {stack[depth]=right;depth++;}
                if dl<=best_d2 {stack[depth]=left;depth++;}
            } else {
                if dl<=best_d2 {stack[depth]=left;depth++;}
                if dr<=best_d2 {stack[depth]=right;depth++;}
            }
        }
    }

    var inside=false;
    if bp._p0!=0u {
        // Slight deterministic ray tilt avoids most edge/vertex degeneracies.
        let ray_dir=normalize(vec3<f32>(1.0,0.017213,0.011923));
        let ray_origin=p+bp.voxel_sz.xyz*vec3<f32>(0.000031,0.000047,0.000059);
        var crossings=0u;
        depth=1u;
        stack[0]=0u;
        loop {
            if depth==0u {break;}
            depth-=1u;
            let node=bvh_nodes[stack[depth]];
            if !ray_box(ray_origin,ray_dir,node) {continue;}
            if node.links.w!=0u {
                for(var i=0u;i<node.links.w;i++) {
                    let ti=bvh_indices[node.links.z+i];
                    let base=ti*3u;
                    if ray_triangle(ray_origin,ray_dir,
                        tri_verts[base].xyz,tri_verts[base+1u].xyz,tri_verts[base+2u].xyz) {
                        crossings++;
                    }
                }
            } else {
                stack[depth]=node.links.x;depth++;
                stack[depth]=node.links.y;depth++;
            }
        }
        inside=(crossings&1u)!=0u;
    }
    let distance=sqrt(max(0.0,best_d2));
    var normal=face_normal;
    if distance>1e-6 {
        let outward=(p-closest)/distance;
        normal=select(outward,-outward,inside);
    }
    let signed_distance=select(distance,-distance,inside);
    textureStore(sdf_out,vec3<i32>(gid),
        vec4<f32>(normal,clamp(signed_distance,-65504.0,65504.0)));
}
