//! Conservative 8^3 virtual bricks with one-voxel trilinear halo.
//! Exterior space beyond the surface band is omitted; all interior bricks stay resident.
use super::bvh::SdfBvh;
use crate::SdfMesh;
use glam::Vec3;

pub const BRICK: u32 = 8;
pub const PITCH: u32 = 10;
pub const EMPTY: u32 = u32::MAX;

#[derive(Debug)]
pub struct SparsePlan {
    pub virtual_to_page: Vec<u32>,
    pub page_to_virtual: Vec<u32>,
    pub atlas_bricks: u32,
    pub atlas_resolution: u32,
}
impl SparsePlan {
    pub fn physical_bytes(&self, texel_bytes: u32) -> u64 {
        u64::from(self.atlas_resolution).pow(3) * u64::from(texel_bytes)
    }
    pub fn resident_bytes(&self, texel_bytes: u32) -> u64 {
        self.physical_bytes(texel_bytes) + (self.virtual_to_page.len() as u64) * 4
    }
}
pub fn plan(
    mesh: &SdfMesh,
    bvh: &SdfBvh,
    max_dimension: u32,
    texel_bytes: u32,
) -> Option<SparsePlan> {
    let n = mesh.resolution.size();
    let side = n / BRICK;
    let count = (side as usize).pow(3);
    let mut active = vec![false; count];
    let span = mesh.bounds.max - mesh.bounds.min;
    let voxel = span / (n as f32);
    let band = voxel.max_element() * 4.0;
    let xyz_to_index = |x: u32, y: u32, z: u32| (x + side * (y + side * z)) as usize;
    // Conservatively mark every brick touched by a triangle's expanded AABB.
    for triangle in bvh.triangles.chunks_exact(3) {
        let v = |i: usize| Vec3::new(triangle[i][0], triangle[i][1], triangle[i][2]);
        let lo = (v(0).min(v(1)).min(v(2)) - Vec3::splat(band) - mesh.bounds.min) / span;
        let hi = (v(0).max(v(1)).max(v(2)) + Vec3::splat(band) - mesh.bounds.min) / span;
        let first = (lo * side as f32)
            .floor()
            .clamp(Vec3::ZERO, Vec3::splat((side - 1) as f32));
        let last = (hi * side as f32)
            .floor()
            .clamp(Vec3::ZERO, Vec3::splat((side - 1) as f32));
        for z in first.z as u32..=last.z as u32 {
            for y in first.y as u32..=last.y as u32 {
                for x in first.x as u32..=last.x as u32 {
                    active[xyz_to_index(x, y, z)] = true;
                }
            }
        }
    }
    // Deep interior can contact a deformable; never discard these bricks.
    if mesh.signed {
        for z in 0..side {
            for y in 0..side {
                for x in 0..side {
                    let idx = xyz_to_index(x, y, z);
                    if active[idx] {
                        continue;
                    }
                    let uv =
                        Vec3::new(x as f32 + 0.5, y as f32 + 0.5, z as f32 + 0.5) / side as f32;
                    let center = mesh.bounds.min + uv * span;
                    if bvh.contains(center) {
                        active[idx] = true;
                    }
                }
            }
        }
    }
    let mut virtual_to_page = vec![EMPTY; count];
    let mut page_to_virtual = Vec::new();
    for (i, &used) in active.iter().enumerate() {
        if used {
            virtual_to_page[i] = page_to_virtual.len() as u32;
            page_to_virtual.push(i as u32);
        }
    }
    if page_to_virtual.is_empty() {
        return None;
    }
    let pages = page_to_virtual.len() as u32;
    let mut atlas_bricks = 1u32;
    while atlas_bricks.checked_pow(3)? < pages {
        atlas_bricks = atlas_bricks.checked_add(1)?;
    }
    let atlas_resolution = atlas_bricks.checked_mul(PITCH)?;
    if atlas_resolution > max_dimension {
        return None;
    }
    let plan = SparsePlan {
        virtual_to_page,
        page_to_virtual,
        atlas_bricks,
        atlas_resolution,
    };
    if plan.resident_bytes(texel_bytes) >= u64::from(n).pow(3) * u64::from(texel_bytes) {
        return None;
    }
    Some(plan)
}
