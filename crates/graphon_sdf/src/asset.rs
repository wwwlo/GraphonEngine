use crate::{
    field::{texture, AtlasLayout},
    sparse, GpuSdf, SdfBounds, SdfResolution,
};
use glam::Vec3;
use sha2::{Digest, Sha256};
/// Portable little-endian dense RGBA16Float asset, with no row padding.
/// All four channels contain IEEE binary16 bit patterns.
#[derive(Clone, Debug)]
pub struct SdfAsset {
    pub bounds: SdfBounds,
    pub resolution: SdfResolution,
    pub signed: bool,
    pub key: [u8; 32],
    pub texels: Vec<u8>,
}
impl SdfAsset {
    pub fn validate(&self) -> Result<(), String> {
        if self.texels.len() as u64 != self.resolution.bytes()
            || !self.bounds.min.is_finite()
            || !self.bounds.max.is_finite()
            || (self.bounds.max - self.bounds.min).min_element() <= 0.0
        {
            return Err("invalid SDF asset".into());
        }
        if self
            .texels
            .chunks_exact(2)
            .any(|p| !half::f16::from_bits(u16::from_le_bytes([p[0], p[1]])).is_finite())
        {
            return Err("nonfinite SDF texel".into());
        }
        Ok(())
    }
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        self.validate()?;
        let mut bytes = Vec::with_capacity(104 + self.texels.len());
        bytes.extend(b"GSDF0001");
        bytes.extend(self.resolution.size().to_le_bytes());
        bytes.extend(u32::from(self.signed).to_le_bytes());
        for v in [self.bounds.min, self.bounds.max] {
            for f in v.to_array() {
                bytes.extend(f.to_le_bytes());
            }
        }
        bytes.extend(self.key);
        bytes.extend(Sha256::digest(&self.texels));
        bytes.extend(&self.texels);
        Ok(bytes)
    }
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        const HEADER: usize = 104;
        if bytes.len() < HEADER || &bytes[..8] != b"GSDF0001" {
            return Err("invalid SDF asset header".into());
        }
        let word =
            |offset: usize| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
        let resolution = match word(8) {
            32 => SdfResolution::R32,
            64 => SdfResolution::R64,
            128 => SdfResolution::R128,
            256 => SdfResolution::R256,
            _ => return Err("invalid SDF resolution".into()),
        };
        if word(12) > 1 || bytes.len() as u64 != HEADER as u64 + resolution.bytes() {
            return Err("invalid SDF payload size/flags".into());
        }
        let v = |offset| {
            Vec3::from_array(std::array::from_fn(|i| {
                f32::from_bits(word(offset + 4 * i))
            }))
        };
        let payload = &bytes[HEADER..];
        if Sha256::digest(payload)[..] != bytes[72..104] {
            return Err("SDF payload checksum mismatch".into());
        }
        let asset = Self {
            bounds: SdfBounds {
                min: v(16),
                max: v(28),
            },
            resolution,
            signed: word(12) == 1,
            key: bytes[40..72].try_into().unwrap(),
            texels: payload.to_vec(),
        };
        asset.validate()?;
        Ok(asset)
    }
    pub fn save(&self, path: impl AsRef<std::path::Path>) -> Result<(), String> {
        std::fs::write(path, self.encode()?).map_err(|e| e.to_string())
    }
    pub fn load(path: impl AsRef<std::path::Path>) -> Result<Self, String> {
        Self::decode(&std::fs::read(path).map_err(|e| e.to_string())?)
    }
    pub fn upload(&self, device: &wgpu::Device, queue: &wgpu::Queue) -> Result<GpuSdf, String> {
        self.validate()?;
        let n = self.resolution.size();
        let tex = texture(device, n, wgpu::TextureFormat::Rgba16Float, true)?;
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &self.texels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(n * 8),
                rows_per_image: Some(n),
            },
            wgpu::Extent3d {
                width: n,
                height: n,
                depth_or_array_layers: n,
            },
        );
        Ok(GpuSdf {
            texture: tex,
            bounds: self.bounds,
            resolution: self.resolution,
            signed: self.signed,
            key: self.key,
            layout: AtlasLayout::dense(n),
        })
    }
}
impl GpuSdf {
    /// Explicit blocking editor/baking operation, never called during a solver step.
    pub fn read_asset(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> Result<SdfAsset, String> {
        let n = self.resolution.size();
        let physical = self.layout.physical_resolution;
        let row_pitch = (physical * 8).div_ceil(256) * 256;
        let bytes = u64::from(row_pitch) * u64::from(physical).pow(2);
        if bytes > device.limits().max_buffer_size {
            return Err("SDF readback exceeds device limit".into());
        }
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("SDF bake readback"),
            size: bytes,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &self.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row_pitch),
                    rows_per_image: Some(physical),
                },
            },
            wgpu::Extent3d {
                width: physical,
                height: physical,
                depth_or_array_layers: physical,
            },
        );
        queue.submit([encoder.finish()]);
        let slice = staging.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|e| e.to_string())?;
        rx.recv()
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        let mapped = slice.get_mapped_range().map_err(|e| e.to_string())?;
        let texels = if let Some(page_map) = &self.layout.page_indices {
            let mut dense = vec![0u8; self.resolution.bytes() as usize];
            // Missing bricks are guaranteed exterior; encode positive far field.
            for pixel in dense.chunks_exact_mut(8) {
                pixel[6] = 0xff;
                pixel[7] = 0x7b;
            }
            let bricks = n / sparse::BRICK;
            let a = self.layout.atlas_bricks;
            for z in 0..n {
                for y in 0..n {
                    for x in 0..n {
                        let page_id = ((x / 8) + bricks * ((y / 8) + bricks * (z / 8))) as usize;
                        let page = page_map[page_id];
                        if page == sparse::EMPTY {
                            continue;
                        }
                        let px = (page % a) * sparse::PITCH + 1 + x % 8;
                        let py = ((page / a) % a) * sparse::PITCH + 1 + y % 8;
                        let pz = (page / (a * a)) * sparse::PITCH + 1 + z % 8;
                        let src = (pz as usize * physical as usize + py as usize)
                            * row_pitch as usize
                            + px as usize * 8;
                        let dst = (((z * n + y) * n + x) as usize) * 8;
                        dense[dst..dst + 8].copy_from_slice(&mapped[src..src + 8]);
                    }
                }
            }
            dense
        } else {
            mapped.to_vec()
        };
        drop(mapped);
        staging.unmap();
        let asset = SdfAsset {
            bounds: self.bounds,
            resolution: self.resolution,
            signed: self.signed,
            key: self.key,
            texels,
        };
        asset.validate()?;
        Ok(asset)
    }
}
