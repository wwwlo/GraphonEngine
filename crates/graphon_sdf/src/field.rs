use crate::{sparse::SparsePlan, SdfBounds, SdfResolution};
use wgpu::util::DeviceExt;

pub(crate) struct AtlasLayout {
    pub page_table: Option<wgpu::Buffer>,
    pub page_indices: Option<Vec<u32>>,
    pub atlas_bricks: u32,
    pub physical_resolution: u32,
}
impl AtlasLayout {
    pub fn dense(n: u32) -> Self {
        Self {
            page_table: None,
            page_indices: None,
            atlas_bricks: 0,
            physical_resolution: n,
        }
    }
    pub fn from_plan(device: &wgpu::Device, n: u32, plan: Option<SparsePlan>) -> Self {
        let Some(plan) = plan else {
            return Self::dense(n);
        };
        let page_table = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("SDF sparse page map"),
            contents: bytemuck::cast_slice(&plan.virtual_to_page),
            usage: wgpu::BufferUsages::STORAGE,
        });
        Self {
            page_table: Some(page_table),
            page_indices: Some(plan.virtual_to_page),
            atlas_bricks: plan.atlas_bricks,
            physical_resolution: plan.atlas_resolution,
        }
    }
    pub fn bytes(&self, texel_bytes: u64) -> u64 {
        u64::from(self.physical_resolution).pow(3) * texel_bytes
            + self.page_indices.as_ref().map_or(0, |p| p.len() as u64 * 4)
    }
}
/// Physics/legacy representation, normal.xyz and signed (or unsigned) distance in W.
pub struct GpuSdf {
    pub texture: wgpu::Texture,
    pub bounds: SdfBounds,
    pub resolution: SdfResolution,
    pub signed: bool,
    pub key: [u8; 32],
    pub(crate) layout: AtlasLayout,
}
impl GpuSdf {
    pub fn resident_bytes(&self) -> u64 {
        self.layout.bytes(8)
    }
    pub fn page_table(&self) -> Option<&wgpu::Buffer> {
        self.layout.page_table.as_ref()
    }
    pub fn atlas_bricks(&self) -> u32 {
        self.layout.atlas_bricks
    }
}
pub(crate) fn texture(
    device: &wgpu::Device,
    n: u32,
    format: wgpu::TextureFormat,
    storage: bool,
) -> Result<wgpu::Texture, String> {
    if n == 0 || n > device.limits().max_texture_dimension_3d {
        return Err("3D SDF texture exceeds device limit".into());
    }
    let mut usage = wgpu::TextureUsages::TEXTURE_BINDING
        | wgpu::TextureUsages::COPY_SRC
        | wgpu::TextureUsages::COPY_DST;
    if storage {
        usage |= wgpu::TextureUsages::STORAGE_BINDING;
    }
    Ok(device.create_texture(&wgpu::TextureDescriptor {
        label: Some("local SDF atlas"),
        size: wgpu::Extent3d {
            width: n,
            height: n,
            depth_or_array_layers: n,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D3,
        format,
        usage,
        view_formats: &[],
    }))
}
