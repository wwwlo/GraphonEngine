//! Deterministic median-split triangle BVH for the accelerated GPU SDF baker.
//! Layout is a fixed 48-byte GPU ABI: AABB min/max and left/right/first/count.
use bytemuck::{Pod,Zeroable};
use glam::Vec3;

#[repr(C)]
#[derive(Clone,Copy,Default,Debug,Pod,Zeroable)]
pub struct SdfBvhNode {
    pub min:[f32;4],
    pub max:[f32;4],
    /// For an internal node: [left,right,0,0].
    /// For a leaf: [0,0,first_tri_index,tri_count].
    pub links:[u32;4],
}

#[derive(Clone,Debug)]
pub struct SdfAcceleration {
    pub nodes:Vec<SdfBvhNode>,
    pub indices:Vec<u32>,
}

fn vertex(v:[f32;4])->Vec3 {Vec3::new(v[0],v[1],v[2])}
fn triangle_bounds(tris:&[[f32;4]],index:u32)->(Vec3,Vec3,Vec3) {
    let a=vertex(tris[index as usize*3]);
    let b=vertex(tris[index as usize*3+1]);
    let c=vertex(tris[index as usize*3+2]);
    (a.min(b).min(c),a.max(b).max(c),(a+b+c)/3.)
}

fn build_node(tris:&[[f32;4]],order:&mut [u32],begin:usize,nodes:&mut Vec<SdfBvhNode>)
    -> Result<u32,String>
{
    let id=u32::try_from(nodes.len()).map_err(|_|"SDF BVH node index overflow")?;
    nodes.push(SdfBvhNode::default());
    let mut min=Vec3::splat(f32::INFINITY);
    let mut max=Vec3::splat(f32::NEG_INFINITY);
    let mut cmin=Vec3::splat(f32::INFINITY);
    let mut cmax=Vec3::splat(f32::NEG_INFINITY);
    for &tri in order.iter() {
        let (lo,hi,center)=triangle_bounds(tris,tri);
        min=min.min(lo);max=max.max(hi);
        cmin=cmin.min(center);cmax=cmax.max(center);
    }
    let links=if order.len()<=8 {
        [0,0,u32::try_from(begin).map_err(|_|"SDF BVH leaf offset overflow")?,
            order.len() as u32]
    } else {
        let extent=cmax-cmin;
        let axis=if extent.y>extent.x && extent.y>=extent.z {1}
            else if extent.z>extent.x && extent.z>extent.y {2} else {0};
        order.sort_by(|&a,&b| {
            let center_a=triangle_bounds(tris,a).2[axis];
            let center_b=triangle_bounds(tris,b).2[axis];
            center_a.total_cmp(&center_b).then(a.cmp(&b))
        });
        let mid=order.len()/2;
        let (left,right)=order.split_at_mut(mid);
        let a=build_node(tris,left,begin,nodes)?;
        let b=build_node(tris,right,begin+mid,nodes)?;
        [a,b,0,0]
    };
    nodes[id as usize]=SdfBvhNode {
        min:min.extend(0.).to_array(),
        max:max.extend(0.).to_array(),
        links,
    };
    Ok(id)
}

impl SdfAcceleration {
    pub fn build(triangles:&[[f32;4]])->Result<Self,String> {
        if triangles.is_empty() || triangles.len()%3!=0
            || triangles.len()/3>u32::MAX as usize {
            return Err("invalid SDF triangle stream for BVH".into());
        }
        let count=triangles.len()/3;
        let mut order=(0..count as u32).collect::<Vec<_>>();
        let mut nodes=Vec::with_capacity(count.div_ceil(4)*2+1);
        build_node(triangles,&mut order,0,&mut nodes)?;
        Ok(Self{nodes,indices:order})
    }
}
