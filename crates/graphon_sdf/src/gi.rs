use crate::{field::AtlasLayout, SdfBounds, SdfMesh, SdfResolution};
use bytemuck::{Pod, Zeroable};
/// Only returned for no material/unresolved footprint. Caller IDs must differ.
pub const UNKNOWN_MATERIAL: u32 = u32::MAX;
/// GPU sampling contract; bindings are documented in the include. A missing page
/// or out-of-domain point is not a distance and must go to fallback.
pub const GI_SAMPLE: &str = include_str!("../shaders/gi_sample.wgsl");
pub(crate) fn validate_materials(mesh: &SdfMesh, materials: Option<&[u32]>) -> Result<(), String> {
    if let Some(ids) = materials {
        if ids.len() != mesh.triangles.len() / 3 || ids.contains(&UNKNOWN_MATERIAL) {
            return Err("GI SDF requires one non-reserved material ID per source triangle".into());
        }
    }
    Ok(())
}
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct GiGridParams {
    pub grid_min: [f32; 4],
    pub voxel: [f32; 4],
    pub counts: [u32; 4],
}
/// Strict distance-only GPU representation. No physics RGBA field is created.
/// Optional point material IDs use a separate R32Uint atlas, never filtered.
pub struct GiSdf {
    pub distance: wgpu::Texture,
    pub materials: Option<wgpu::Texture>,
    pub bounds: SdfBounds,
    pub resolution: SdfResolution,
    pub signed: bool,
    pub geometry_key: [u8; 32],
    pub(crate) layout: AtlasLayout,
}
impl GiSdf {
    pub fn resident_bytes(&self) -> u64 {
        self.layout
            .bytes(if self.materials.is_some() { 6 } else { 2 })
    }
    pub fn page_table(&self) -> Option<&wgpu::Buffer> {
        self.layout.page_table.as_ref()
    }
    pub fn physical_resolution(&self) -> u32 {
        self.layout.physical_resolution
    }
    pub fn grid_params(&self) -> GiGridParams {
        let n = self.resolution.size();
        GiGridParams {
            grid_min: self.bounds.min.extend(0.).to_array(),
            voxel: ((self.bounds.max - self.bounds.min) / n as f32)
                .extend(0.)
                .to_array(),
            counts: [
                n,
                self.layout.atlas_bricks,
                u32::from(self.signed),
                u32::from(self.materials.is_some()),
            ],
        }
    }
}
