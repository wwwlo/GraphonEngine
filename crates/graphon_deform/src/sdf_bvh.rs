//! CPU-built, GPU-traversed median BVH for mesh SDF baking.
//! Balanced binary tree, 4 triangles per leaf. Flat, 48-byte GPU ABI.
use crate::sdf::SdfMesh;
use bytemuck::{Pod, Zeroable};
use glam::Vec3;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Debug)]
pub struct BvhNode {
    pub min: [f32; 4],
    pub max: [f32; 4],
    /// left child, right child, first triangle, triangle count (0 for branch).
    pub meta: [u32; 4],
}

#[derive(Debug)]
pub struct SdfBvh {
    pub nodes: Vec<BvhNode>,
    pub triangles: Vec<[f32; 4]>,
}

pub fn build(mesh: &SdfMesh) -> Result<SdfBvh, String> {
    let count = mesh.triangles.len() / 3;
    if count == 0 || count > u32::MAX as usize / 2 {
        return Err("unsupported SDF BVH triangle count".into());
    }
    let mut ids: Vec<usize> = (0..count).collect();
    let mut nodes = Vec::with_capacity(count * 2);
    fn bounds(mesh: &SdfMesh, id: usize) -> (Vec3, Vec3, Vec3) {
        let v = |i: usize| Vec3::from_array(mesh.triangles[3 * id + i][..3].try_into().unwrap());
        let a = v(0);
        let b = v(1);
        let c = v(2);
        (a.min(b).min(c), a.max(b).max(c), (a + b + c) / 3.0)
    }
    fn recurse(
        mesh: &SdfMesh,
        ids: &mut [usize],
        first: usize,
        nodes: &mut Vec<BvhNode>,
    ) -> Result<u32, String> {
        let index = u32::try_from(nodes.len()).map_err(|_| "SDF BVH node overflow")?;
        let (mut lo, mut hi) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
        let (mut cl, mut ch) = (lo, hi);
        for &id in ids.iter() {
            let (a, b, c) = bounds(mesh, id);
            lo = lo.min(a);
            hi = hi.max(b);
            cl = cl.min(c);
            ch = ch.max(c);
        }
        nodes.push(BvhNode {
            min: lo.extend(0.0).to_array(),
            max: hi.extend(0.0).to_array(),
            meta: [0; 4],
        });
        if ids.len() <= 4 {
            nodes[index as usize].meta = [
                0,
                0,
                u32::try_from(first).map_err(|_| "SDF BVH offset overflow")?,
                ids.len() as u32,
            ];
        } else {
            let delta = ch - cl;
            let axis = if delta.x >= delta.y && delta.x >= delta.z {
                0
            } else if delta.y >= delta.z {
                1
            } else {
                2
            };
            ids.sort_unstable_by(|&a, &b| {
                bounds(mesh, a).2[axis]
                    .total_cmp(&bounds(mesh, b).2[axis])
                    .then(a.cmp(&b))
            });
            let mid = ids.len() / 2;
            let (lhs, rhs) = ids.split_at_mut(mid);
            let left = recurse(mesh, lhs, first, nodes)?;
            let right = recurse(mesh, rhs, first + mid, nodes)?;
            nodes[index as usize].meta = [left, right, 0, 0];
        }
        Ok(index)
    }
    recurse(mesh, &mut ids, 0, &mut nodes)?;
    let mut triangles = Vec::with_capacity(mesh.triangles.len());
    for id in ids {
        triangles.extend_from_slice(&mesh.triangles[id * 3..id * 3 + 3]);
    }
    Ok(SdfBvh { nodes, triangles })
}

impl SdfBvh {
    /// Odd/even ray crossing against the same balanced BVH used by the GPU.
    pub fn contains(&self, point: Vec3) -> bool {
        let ray = Vec3::new(1.0, 0.371, 0.197).normalize();
        fn box_hit(p: Vec3, d: Vec3, min: Vec3, max: Vec3) -> bool {
            let mut near = f32::NEG_INFINITY;
            let mut far = f32::INFINITY;
            for k in 0..3 {
                if d[k].abs() < 1e-9 {
                    if p[k] < min[k] || p[k] > max[k] {
                        return false;
                    }
                } else {
                    let a = (min[k] - p[k]) / d[k];
                    let b = (max[k] - p[k]) / d[k];
                    near = near.max(a.min(b));
                    far = far.min(a.max(b));
                }
            }
            far >= near.max(0.0)
        }
        fn triangle_hit(p: Vec3, d: Vec3, a: Vec3, b: Vec3, c: Vec3) -> bool {
            let e1 = b - a;
            let e2 = c - a;
            let h = d.cross(e2);
            let det = e1.dot(h);
            if det.abs() < 1e-9 {
                return false;
            }
            let inv = det.recip();
            let s = p - a;
            let u = s.dot(h) * inv;
            if !(0.0..=1.0).contains(&u) {
                return false;
            }
            let q = s.cross(e1);
            let v = d.dot(q) * inv;
            v >= 0.0 && u + v <= 1.0 && e2.dot(q) * inv > 1e-6
        }
        let mut stack = vec![0usize];
        let mut parity = false;
        while let Some(index) = stack.pop() {
            let node = &self.nodes[index];
            let to = |arr: [f32; 4]| Vec3::new(arr[0], arr[1], arr[2]);
            if !box_hit(point, ray, to(node.min), to(node.max)) {
                continue;
            }
            if node.meta[3] > 0 {
                for i in node.meta[2]..node.meta[2] + node.meta[3] {
                    let base = 3 * i as usize;
                    let a = to(self.triangles[base]);
                    let b = to(self.triangles[base + 1]);
                    let c = to(self.triangles[base + 2]);
                    if triangle_hit(point, ray, a, b, c) {
                        parity = !parity;
                    }
                }
            } else {
                stack.push(node.meta[0] as usize);
                stack.push(node.meta[1] as usize);
            }
        }
        parity
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sdf::{OpenMeshPolicy, SdfResolution};
    #[test]
    fn bvh_covers_all_triangles() {
        let v = [[0., 0., 0.], [1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
        let f = [[0, 2, 1], [0, 1, 3], [0, 3, 2], [1, 2, 3]];
        let mesh =
            SdfMesh::prepare(&v, &f, SdfResolution::R32, 0.1, OpenMeshPolicy::Reject).unwrap();
        let tree = build(&mesh).unwrap();
        assert_eq!(tree.triangles.len(), mesh.triangles.len());
        assert_eq!(tree.nodes[0].meta[3], 4);
        assert_eq!(std::mem::size_of::<BvhNode>(), 48);
    }
}
