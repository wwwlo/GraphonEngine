//! CPU-built, GPU-traversed median BVH for mesh SDF baking.
//! Balanced binary tree, 4 triangles per leaf. Flat, 48-byte GPU ABI.
use crate::SdfMesh;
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
    build_triangles(&mesh.triangles)
}

pub(super) fn build_triangles(source: &[[f32; 4]]) -> Result<SdfBvh, String> {
    let count = source.len() / 3;
    if count == 0 || count > u32::MAX as usize / 2 {
        return Err("unsupported SDF BVH triangle count".into());
    }
    let mut ids: Vec<usize> = (0..count).collect();
    let mut nodes = Vec::with_capacity(count * 2);
    fn bounds(source: &[[f32; 4]], id: usize) -> (Vec3, Vec3, Vec3) {
        let v = |i: usize| Vec3::from_array(source[3 * id + i][..3].try_into().unwrap());
        let a = v(0);
        let b = v(1);
        let c = v(2);
        (a.min(b).min(c), a.max(b).max(c), (a + b + c) / 3.0)
    }
    fn recurse(
        source: &[[f32; 4]],
        ids: &mut [usize],
        first: usize,
        nodes: &mut Vec<BvhNode>,
    ) -> Result<u32, String> {
        let index = u32::try_from(nodes.len()).map_err(|_| "SDF BVH node overflow")?;
        let (mut lo, mut hi) = (Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY));
        let (mut cl, mut ch) = (lo, hi);
        for &id in ids.iter() {
            let (a, b, c) = bounds(source, id);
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
                bounds(source, a).2[axis]
                    .total_cmp(&bounds(source, b).2[axis])
                    .then(a.cmp(&b))
            });
            let mid = ids.len() / 2;
            let (lhs, rhs) = ids.split_at_mut(mid);
            let left = recurse(source, lhs, first, nodes)?;
            let right = recurse(source, rhs, first + mid, nodes)?;
            nodes[index as usize].meta = [left, right, 0, 0];
        }
        Ok(index)
    }
    recurse(source, &mut ids, 0, &mut nodes)?;
    let mut triangles = Vec::with_capacity(source.len());
    for id in ids {
        let mut triangle: [[f32; 4]; 3] = source[id * 3..id * 3 + 3].try_into().unwrap();
        // Word 3 is a u32 in WGSL (no fp conversion), not a position component.
        triangle[0][3] = f32::from_bits(id as u32);
        triangles.extend_from_slice(&triangle);
    }
    Ok(SdfBvh { nodes, triangles })
}

impl SdfBvh {
    /// Odd/even ray crossing against the same balanced BVH used by the GPU.
    pub fn contains(&self, point: Vec3) -> bool {
        fn triangle_hit(p: Vec3, a: Vec3, b: Vec3, c: Vec3) -> bool {
            fn edge(a: Vec3, b: Vec3) -> f32 {
                let (ab, ba) = (a.y * b.z, a.z * b.y);
                if (ab - ba).abs() <= 0.00000048 * (ab.abs() + ba.abs()) {
                    return 0.;
                }
                if a.y > b.y || (a.y == b.y && a.z > b.z) {
                    -(b.y * a.z - b.z * a.y)
                } else {
                    a.y * b.z - a.z * b.y
                }
            }
            fn accept(e: f32, a: Vec3, b: Vec3) -> bool {
                e > 0. || (e == 0. && (b.z > a.z || (b.z == a.z && b.y < a.y)))
            }
            let orientation = edge(b - a, c - a);
            if orientation == 0. {
                return false;
            }
            let (mut b, mut c) = (b - p, c - p);
            let a = a - p;
            if orientation < 0. {
                std::mem::swap(&mut b, &mut c);
            }
            let (ea, eb, ec) = (edge(b, c), edge(c, a), edge(a, b));
            accept(ea, b, c)
                && accept(eb, c, a)
                && accept(ec, a, b)
                && ea * a.x + eb * b.x + ec * c.x > 0.
        }
        let mut stack = vec![0usize];
        let mut parity = false;
        while let Some(index) = stack.pop() {
            let node = &self.nodes[index];
            let to = |arr: [f32; 4]| Vec3::new(arr[0], arr[1], arr[2]);
            if node.max[0] < point.x
                || point.y < node.min[1]
                || point.y > node.max[1]
                || point.z < node.min[2]
                || point.z > node.max[2]
            {
                continue;
            }
            if node.meta[3] > 0 {
                for i in node.meta[2]..node.meta[2] + node.meta[3] {
                    let base = 3 * i as usize;
                    let a = to(self.triangles[base]);
                    let b = to(self.triangles[base + 1]);
                    let c = to(self.triangles[base + 2]);
                    if triangle_hit(point, a, b, c) {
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
    use crate::{OpenMeshPolicy, SdfResolution};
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
