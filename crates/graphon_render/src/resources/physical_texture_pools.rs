//! Native GPU texture-array pools for original .gtex mip blocks and existing
//! decoded RGBA8 mip chains. Descriptor IDs never depend on physical location,
//! and native RGBA8 uploads borrow the current CPU pixels without cloning them.

use std::collections::BTreeSet;

use crate::textures::{NativeTextureFormat, NativeTexturePayload, TextureAsset, TextureLibrary};
use wgpu::{
    Device, Extent3d, Origin3d, Queue, TexelCopyBufferLayout, TexelCopyTextureInfo, Texture,
    TextureDescriptor, TextureDimension, TextureFormat, TextureUsages, TextureView,
    TextureViewDescriptor, TextureViewDimension,
};

const MAX_POOL_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum TextureRole {
    Color,
    Data,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhysicalTextureLocation {
    pub pool: u32,
    pub layer: u32,
    pub format: TextureFormat,
    pub width: u32,
    pub height: u32,
    pub mip_count: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PhysicalPoolUpdates {
    pub uploaded_textures: usize,
    pub uploaded_bytes: u64,
    pub allocated_pools: usize,
    pub fallback_textures: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PoolKey {
    role: TextureRole,
    format: TextureFormat,
    width: u32,
    height: u32,
    mip_count: u32,
}

impl PoolKey {
    fn from_native(role: TextureRole, image: &NativeTexturePayload) -> Self {
        let srgb = role == TextureRole::Color && image.srgb;
        let format = match image.format {
            NativeTextureFormat::Rgba8 if srgb => TextureFormat::Rgba8UnormSrgb,
            NativeTextureFormat::Rgba8 => TextureFormat::Rgba8Unorm,
            NativeTextureFormat::Rgba16Float => TextureFormat::Rgba16Float,
            NativeTextureFormat::Bc1 if srgb => TextureFormat::Bc1RgbaUnormSrgb,
            NativeTextureFormat::Bc1 => TextureFormat::Bc1RgbaUnorm,
            NativeTextureFormat::Bc3 if srgb => TextureFormat::Bc3RgbaUnormSrgb,
            NativeTextureFormat::Bc3 => TextureFormat::Bc3RgbaUnorm,
            NativeTextureFormat::Bc4 => TextureFormat::Bc4RUnorm,
            NativeTextureFormat::Bc5 => TextureFormat::Bc5RgUnorm,
            NativeTextureFormat::Bc6hUfloat => TextureFormat::Bc6hRgbUfloat,
            NativeTextureFormat::Bc6hFloat => TextureFormat::Bc6hRgbFloat,
            NativeTextureFormat::Bc7 if srgb => TextureFormat::Bc7RgbaUnormSrgb,
            NativeTextureFormat::Bc7 => TextureFormat::Bc7RgbaUnorm,
        };
        let (width, height) = image.base_extent();
        Self {
            role,
            format,
            width,
            height,
            mip_count: image.mips.len() as u32,
        }
    }

    fn rgba8(role: TextureRole) -> Self {
        Self {
            role,
            format: if role == TextureRole::Color {
                TextureFormat::Rgba8UnormSrgb
            } else {
                TextureFormat::Rgba8Unorm
            },
            width: crate::textures::TEXTURE_SIZE,
            height: crate::textures::TEXTURE_SIZE,
            mip_count: crate::textures::TEXTURE_MIP_LEVELS,
        }
    }

    fn max_capacity(&self, encoded_bytes: u64, device: &Device) -> u32 {
        (MAX_POOL_BYTES / encoded_bytes.max(1))
            .max(1)
            .min(device.limits().max_texture_array_layers as u64) as u32
    }
}

struct PhysicalPool {
    key: PoolKey,
    texture: Texture,
    view: TextureView,
    capacity: u32,
    next_layer: u32,
    free: BTreeSet<u32>,
    in_use: u32,
}

impl PhysicalPool {
    fn create_texture(device: &Device, key: PoolKey, capacity: u32) -> (Texture, TextureView) {
        let texture = graphon_gfx::create_texture_with_sharing(
            device,
            &TextureDescriptor {
                label: Some("native physical material texture pool"),
                size: Extent3d {
                    width: key.width,
                    height: key.height,
                    depth_or_array_layers: capacity,
                },
                mip_level_count: key.mip_count,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: key.format,
                usage: TextureUsages::TEXTURE_BINDING
                    | TextureUsages::COPY_DST
                    | TextureUsages::COPY_SRC,
                view_formats: &[],
            },
            graphon_gfx::device_has_async_compute(device),
        );
        let view = texture.create_view(&TextureViewDescriptor {
            label: Some("native physical material pool array view"),
            dimension: Some(TextureViewDimension::D2Array),
            ..Default::default()
        });
        (texture, view)
    }

    fn new(device: &Device, key: PoolKey) -> Self {
        let (texture, view) = Self::create_texture(device, key, 1);
        Self {
            key,
            texture,
            view,
            capacity: 1,
            next_layer: 0,
            free: BTreeSet::new(),
            in_use: 0,
        }
    }

    fn can_allocate(&self, limit: u32) -> bool {
        !self.free.is_empty() || self.next_layer < limit
    }

    fn allocate(&mut self, device: &Device, queue: &Queue, limit: u32) -> u32 {
        if let Some(layer) = self.free.pop_first() {
            self.in_use += 1;
            return layer;
        }
        if self.next_layer == self.capacity {
            let capacity = self.capacity.saturating_mul(2).min(limit);
            assert!(capacity > self.capacity, "physical pool capacity exhausted");
            let (new_texture, new_view) = Self::create_texture(device, self.key, capacity);
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("physical texture pool GPU migration"),
            });
            for mip in 0..self.key.mip_count {
                encoder.copy_texture_to_texture(
                    TexelCopyTextureInfo {
                        texture: &self.texture,
                        mip_level: mip,
                        origin: Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    TexelCopyTextureInfo {
                        texture: &new_texture,
                        mip_level: mip,
                        origin: Origin3d::ZERO,
                        aspect: wgpu::TextureAspect::All,
                    },
                    Extent3d {
                        // wgpu validates compressed copy extents against
                        // physical block-rounded mip dimensions, not the
                        // virtual dimensions (2x2/1x1 BC mips are 4x4).
                        width: (self.key.width >> mip).max(
                            if matches!(
                                self.key.format,
                                TextureFormat::Rgba8Unorm
                                    | TextureFormat::Rgba8UnormSrgb
                                    | TextureFormat::Rgba16Float
                            ) {
                                1
                            } else {
                                4
                            },
                        ),
                        height: (self.key.height >> mip).max(
                            if matches!(
                                self.key.format,
                                TextureFormat::Rgba8Unorm
                                    | TextureFormat::Rgba8UnormSrgb
                                    | TextureFormat::Rgba16Float
                            ) {
                                1
                            } else {
                                4
                            },
                        ),
                        depth_or_array_layers: self.capacity,
                    },
                );
            }
            queue.submit([encoder.finish()]);
            self.texture = new_texture;
            self.view = new_view;
            self.capacity = capacity;
        }
        let layer = self.next_layer;
        self.next_layer += 1;
        self.in_use += 1;
        layer
    }

    fn release(&mut self, layer: u32) {
        if layer < self.next_layer && self.free.insert(layer) {
            self.in_use -= 1;
            // A high-watermark alone overstates the number of layers that
            // still need backing storage after texture retirement.
            while self.next_layer > 0 && self.free.remove(&(self.next_layer - 1)) {
                self.next_layer -= 1;
            }
        }
    }

    /// Shrink only when all remaining logical layers fit without remapping.
    /// The copy is submitted before the replacement view is published; wgpu
    /// keeps the old texture alive for commands already referencing it.
    fn shrink_to_fit(&mut self, device: &Device, queue: &Queue) -> bool {
        if self.in_use == 0 {
            return false;
        }
        let capacity = self.next_layer.max(1).next_power_of_two();
        if capacity >= self.capacity || capacity > self.capacity / 4 {
            return false;
        }
        let (new_texture, new_view) = Self::create_texture(device, self.key, capacity);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("physical texture pool shrink migration"),
        });
        let (block_width, block_height) = match self.key.format {
            TextureFormat::Bc1RgbaUnorm
            | TextureFormat::Bc1RgbaUnormSrgb
            | TextureFormat::Bc3RgbaUnorm
            | TextureFormat::Bc3RgbaUnormSrgb
            | TextureFormat::Bc4RUnorm
            | TextureFormat::Bc5RgUnorm
            | TextureFormat::Bc6hRgbUfloat
            | TextureFormat::Bc6hRgbFloat
            | TextureFormat::Bc7RgbaUnorm
            | TextureFormat::Bc7RgbaUnormSrgb => (4, 4),
            _ => (1, 1),
        };
        for mip in 0..self.key.mip_count {
            encoder.copy_texture_to_texture(
                TexelCopyTextureInfo {
                    texture: &self.texture,
                    mip_level: mip,
                    origin: Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                TexelCopyTextureInfo {
                    texture: &new_texture,
                    mip_level: mip,
                    origin: Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                Extent3d {
                    width: (self.key.width >> mip).max(block_width),
                    height: (self.key.height >> mip).max(block_height),
                    depth_or_array_layers: self.next_layer,
                },
            );
        }
        queue.submit([encoder.finish()]);
        self.texture = new_texture;
        self.view = new_view;
        self.capacity = capacity;
        true
    }

    fn bytes_reserved(&self) -> u64 {
        // Size includes every mip, including the minimum one-block BC levels.
        let (bw, bh, block_bytes) = match self.key.format {
            TextureFormat::Rgba8Unorm | TextureFormat::Rgba8UnormSrgb => (1, 1, 4),
            TextureFormat::Rgba16Float => (1, 1, 8),
            TextureFormat::Bc1RgbaUnorm
            | TextureFormat::Bc1RgbaUnormSrgb
            | TextureFormat::Bc4RUnorm => (4, 4, 8),
            _ => (4, 4, 16),
        };
        (0..self.key.mip_count)
            .map(|mip| {
                let w = (self.key.width >> mip).max(1).div_ceil(bw);
                let h = (self.key.height >> mip).max(1).div_ceil(bh);
                w as u64 * h as u64 * block_bytes
            })
            .sum::<u64>()
            * self.capacity as u64
    }

    fn upload(&self, queue: &Queue, layer: u32, image: &NativeTexturePayload) -> u64 {
        let (block_width, block_height, block_bytes) = image.format.block_layout();
        for (mip, level) in image.mips.iter().enumerate() {
            queue.write_texture(
                TexelCopyTextureInfo {
                    texture: &self.texture,
                    mip_level: mip as u32,
                    origin: Origin3d {
                        x: 0,
                        y: 0,
                        z: layer,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                &level.bytes,
                TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(level.width.div_ceil(block_width) * block_bytes as u32),
                    rows_per_image: Some(level.height.div_ceil(block_height)),
                },
                Extent3d {
                    // Required by wgpu's block-aligned texture-copy
                    // validator, including terminal BC mip levels.
                    width: level.width.max(block_width),
                    height: level.height.max(block_height),
                    depth_or_array_layers: 1,
                },
            );
        }
        image.encoded_bytes()
    }

    /// Reuse the RGBA8 bytes already held by TextureLibrary. This uploads
    /// exactly the existing mip chain, with no second CPU-side image cache
    /// and without allocating a legacy RGBA array slice.
    fn upload_rgba(&self, queue: &Queue, layer: u32, asset: &TextureAsset) -> u64 {
        let mut uploaded = 0u64;
        for (mip, bytes) in std::iter::once(&asset.rgba)
            .chain(asset.mips.iter())
            .enumerate()
        {
            let width = (crate::textures::TEXTURE_SIZE >> mip).max(1);
            let height = width;
            queue.write_texture(
                TexelCopyTextureInfo {
                    texture: &self.texture,
                    mip_level: mip as u32,
                    origin: Origin3d {
                        x: 0,
                        y: 0,
                        z: layer,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                bytes,
                TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(width * 4),
                    rows_per_image: Some(height),
                },
                Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
            );
            uploaded += bytes.len() as u64;
        }
        uploaded
    }
}

/// Validate the full CPU mip chain before attempting an RGBA native upload.
/// Incomplete assets remain on the existing compatibility path.
fn rgba8_payload_bytes(asset: &TextureAsset) -> Option<u64> {
    if !asset.native_rgba_enabled
        || asset.mips.len() != (crate::textures::TEXTURE_MIP_LEVELS - 1) as usize
    {
        return None;
    }
    let mut total = 0u64;
    for (mip, bytes) in std::iter::once(&asset.rgba)
        .chain(asset.mips.iter())
        .enumerate()
    {
        let width = (crate::textures::TEXTURE_SIZE >> mip).max(1) as usize;
        if bytes.len() != width * width * 4 {
            return None;
        }
        total += bytes.len() as u64;
    }
    Some(total)
}

#[derive(Clone, Copy, Debug, Default)]
enum LogicalState {
    #[default]
    Empty,
    Fallback {
        generation: u64,
    },
    Native {
        generation: u64,
        pool: u32,
        layer: u32,
    },
}

impl LogicalState {
    fn generation(self) -> u64 {
        match self {
            Self::Empty => 0,
            Self::Fallback { generation } | Self::Native { generation, .. } => generation,
        }
    }
}

/// Native GPU storage for material images, shared by Material, Post and Sky
/// Shader Graph. Legacy RGBA arrays are retained only for consumers and
/// formats that still require their compatibility path.
#[derive(Default)]
pub struct PhysicalTexturePools {
    pools: Vec<Option<PhysicalPool>>,
    color: Vec<LogicalState>,
    data: Vec<LogicalState>,
    /// Advances when any pool is created, removed, or its TextureView changes.
    view_revision: u64,
    /// A release happened; check for fragmentation only at this event.
    pending_shrink: bool,
}

impl PhysicalTexturePools {
    fn state(&self, role: TextureRole) -> &[LogicalState] {
        match role {
            TextureRole::Color => &self.color,
            TextureRole::Data => &self.data,
        }
    }

    fn states_mut(&mut self, role: TextureRole) -> &mut Vec<LogicalState> {
        match role {
            TextureRole::Color => &mut self.color,
            TextureRole::Data => &mut self.data,
        }
    }

    pub fn location(&self, role: TextureRole, logical_id: u32) -> Option<PhysicalTextureLocation> {
        let LogicalState::Native { pool, layer, .. } =
            *self.state(role).get(logical_id as usize)?
        else {
            return None;
        };
        let entry = self.pools.get(pool as usize)?.as_ref()?;
        Some(PhysicalTextureLocation {
            pool,
            layer,
            format: entry.key.format,
            width: entry.key.width,
            height: entry.key.height,
            mip_count: entry.key.mip_count,
        })
    }

    pub fn view(&self, pool_id: u32) -> Option<&TextureView> {
        self.pools
            .get(pool_id as usize)?
            .as_ref()
            .map(|pool| &pool.view)
    }

    pub fn view_revision(&self) -> u64 {
        self.view_revision
    }

    pub fn pool_count(&self) -> usize {
        self.pools.iter().flatten().count()
    }

    pub fn reserved_bytes(&self) -> u64 {
        self.pools
            .iter()
            .flatten()
            .map(PhysicalPool::bytes_reserved)
            .sum()
    }

    pub fn supports(device: &Device, image: &NativeTexturePayload) -> bool {
        if image.validate().is_err() {
            return false;
        }
        let (w, h) = image.base_extent();
        w <= device.limits().max_texture_dimension_2d
            && h <= device.limits().max_texture_dimension_2d
            && image.mips.len() as u32 <= w.max(h).ilog2() + 1
            && (!image.format.is_bc()
                || device
                    .features()
                    .contains(wgpu::Features::TEXTURE_COMPRESSION_BC))
    }

    pub fn sync(
        &mut self,
        device: &Device,
        queue: &Queue,
        colors: &TextureLibrary,
        data: &TextureLibrary,
    ) -> PhysicalPoolUpdates {
        let mut stats = PhysicalPoolUpdates::default();
        for (role, library) in [(TextureRole::Color, colors), (TextureRole::Data, data)] {
            for index in 0..library.len() {
                self.sync_one(device, queue, role, library, index, &mut stats);
            }
            self.trim(role, library.len());
        }
        self.shrink_unused(device, queue);
        stats.allocated_pools = self.pool_count();
        stats
    }

    pub fn sync_dirty(
        &mut self,
        device: &Device,
        queue: &Queue,
        colors: &TextureLibrary,
        data: &TextureLibrary,
        color_ids: &[usize],
        data_ids: &[usize],
    ) -> PhysicalPoolUpdates {
        let mut stats = PhysicalPoolUpdates::default();
        for index in color_ids.iter().copied() {
            if index < colors.len() {
                self.sync_one(device, queue, TextureRole::Color, colors, index, &mut stats);
            }
        }
        for index in data_ids.iter().copied() {
            if index < data.len() {
                self.sync_one(device, queue, TextureRole::Data, data, index, &mut stats);
            }
        }
        self.trim(TextureRole::Color, colors.len());
        self.trim(TextureRole::Data, data.len());
        self.shrink_unused(device, queue);
        stats.allocated_pools = self.pool_count();
        stats
    }

    fn shrink_unused(&mut self, device: &Device, queue: &Queue) {
        // sync() also runs for unchanged scenes. Do not iterate every pool
        // merely because the camera or frame advanced.
        if !std::mem::take(&mut self.pending_shrink) {
            return;
        }
        for pool in self.pools.iter_mut().flatten() {
            if pool.shrink_to_fit(device, queue) {
                // Invalidate every bind group containing the replaced pool
                // view. Physical layer numbers and logical IDs stay stable.
                self.view_revision = self.view_revision.wrapping_add(1);
            }
        }
    }

    fn trim(&mut self, role: TextureRole, count: usize) {
        let states = self.states_mut(role);
        if count >= states.len() {
            return;
        }
        let retired: Vec<_> = states.drain(count..).collect();
        for state in retired {
            self.release(state);
        }
    }

    fn release(&mut self, state: LogicalState) {
        let LogicalState::Native { pool, layer, .. } = state else {
            return;
        };
        if let Some(slot) = self.pools.get_mut(pool as usize) {
            self.pending_shrink = true;
            let drop_pool = slot.as_mut().is_some_and(|entry| {
                entry.release(layer);
                entry.in_use == 0
            });
            if drop_pool {
                *slot = None;
                self.view_revision = self.view_revision.wrapping_add(1);
            }
        }
    }

    fn acquire(
        &mut self,
        device: &Device,
        queue: &Queue,
        key: PoolKey,
        encoded_bytes: u64,
    ) -> (u32, u32) {
        let limit = key.max_capacity(encoded_bytes, device);
        let id = self.pools.iter().position(|pool| {
            pool.as_ref()
                .is_some_and(|p| p.key == key && p.can_allocate(limit))
        });
        let mut created = false;
        let index = if let Some(index) = id {
            index
        } else {
            created = true;
            let new_pool = PhysicalPool::new(device, key);
            if let Some(index) = self.pools.iter().position(Option::is_none) {
                self.pools[index] = Some(new_pool);
                index
            } else {
                self.pools.push(Some(new_pool));
                self.pools.len() - 1
            }
        };
        let entry = self.pools[index].as_mut().expect("physical pool allocated");
        let old_capacity = entry.capacity;
        let layer = entry.allocate(device, queue, limit);
        if created || old_capacity != entry.capacity {
            self.view_revision = self.view_revision.wrapping_add(1);
        }
        (index as u32, layer)
    }

    fn sync_one(
        &mut self,
        device: &Device,
        queue: &Queue,
        role: TextureRole,
        library: &TextureLibrary,
        index: usize,
        stats: &mut PhysicalPoolUpdates,
    ) {
        let generation = library.generation(index);
        let states = self.states_mut(role);
        if states.len() <= index {
            states.resize(index + 1, LogicalState::Empty);
        }
        if states[index].generation() == generation && generation != 0 {
            return;
        }
        let prior = std::mem::replace(
            &mut self.states_mut(role)[index],
            LogicalState::Fallback { generation },
        );
        let asset = library.asset(index);
        let native = asset
            .native
            .as_deref()
            .filter(|image| Self::supports(device, image));
        // Native compressed payloads take precedence. Ordinary RGBA8
        // textures and decoded unsupported formats may use the same physical
        // descriptor path without retaining a duplicate CPU payload.
        // A bindless-capable but fixed-sampling-limited adapter still uses
        // legacy material arrays. Avoid allocating a redundant RGBA8 pool.
        let rgba_bytes = (native.is_none()
            && super::texture_descriptor_table::supports_native_material_sampling(device))
        .then(|| rgba8_payload_bytes(asset))
        .flatten();
        let (key, payload_bytes) = if let Some(image) = native {
            (PoolKey::from_native(role, image), image.encoded_bytes())
        } else if let Some(bytes) = rgba_bytes {
            (PoolKey::rgba8(role), bytes)
        } else {
            self.release(prior);
            stats.fallback_textures += usize::from(asset.native.is_some());
            return;
        };
        let existing = match prior {
            LogicalState::Native { pool, layer, .. }
                if self
                    .pools
                    .get(pool as usize)
                    .and_then(Option::as_ref)
                    .is_some_and(|entry| entry.key == key) =>
            {
                Some((pool, layer))
            }
            _ => None,
        };
        let (pool, layer) = if let Some(existing) = existing {
            existing
        } else {
            self.release(prior);
            self.acquire(device, queue, key, payload_bytes)
        };
        let entry = self.pools[pool as usize]
            .as_ref()
            .expect("physical pool upload destination");
        stats.uploaded_bytes += if let Some(image) = native {
            entry.upload(queue, layer, image)
        } else {
            entry.upload_rgba(queue, layer, asset)
        };
        stats.uploaded_textures += 1;
        self.states_mut(role)[index] = LogicalState::Native {
            generation,
            pool,
            layer,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::textures::NativeTextureMip;

    fn image(format: NativeTextureFormat, srgb: bool) -> NativeTexturePayload {
        let (bw, bh, bb) = format.block_layout();
        NativeTexturePayload {
            format,
            srgb,
            mips: (0..4)
                .map(|mip| {
                    let side = 8u32 >> mip;
                    NativeTextureMip {
                        width: side,
                        height: side,
                        bytes: vec![
                            0x55 + mip as u8;
                            (side.div_ceil(bw) * side.div_ceil(bh)) as usize * bb
                        ],
                    }
                })
                .collect(),
        }
    }

    #[test]
    fn native_formats_keep_linear_data_and_srgb_color_separate() {
        let asset = image(NativeTextureFormat::Bc1, true);
        let color = PoolKey::from_native(TextureRole::Color, &asset);
        let data = PoolKey::from_native(TextureRole::Data, &asset);
        assert_eq!(color.format, TextureFormat::Bc1RgbaUnormSrgb);
        assert_eq!(data.format, TextureFormat::Bc1RgbaUnorm);
        assert_ne!(color, data);
        // Even when both use the same linear GPU format, semantic roles
        // must never share allocation/retirement state.
        let linear = image(NativeTextureFormat::Bc5, false);
        assert_ne!(
            PoolKey::from_native(TextureRole::Color, &linear),
            PoolKey::from_native(TextureRole::Data, &linear)
        );
        for fmt in [
            NativeTextureFormat::Bc1,
            NativeTextureFormat::Bc3,
            NativeTextureFormat::Bc4,
            NativeTextureFormat::Bc5,
            NativeTextureFormat::Bc6hUfloat,
            NativeTextureFormat::Bc6hFloat,
            NativeTextureFormat::Bc7,
            NativeTextureFormat::Rgba8,
            NativeTextureFormat::Rgba16Float,
        ] {
            assert!(image(fmt, true).validate().is_ok(), "{fmt:?}");
        }
    }

    #[test]
    fn invalid_native_blocks_cannot_enter_gpu_pools() {
        let mut asset = image(NativeTextureFormat::Bc5, false);
        asset.mips[2].bytes.pop();
        assert!(asset.validate().is_err());
        let mut asset = image(NativeTextureFormat::Bc1, false);
        asset.mips[0].width = 7;
        assert!(asset.validate().is_err());
    }

    #[test]
    fn native_rgba8_uses_existing_cpu_mips_without_cloning() {
        let mut library = TextureLibrary::with_white_layer();
        assert_eq!(rgba8_payload_bytes(library.asset(0)), None);
        let id = library.push("procedural-rgba".into(), &[255, 0, 0, 255], 1, 1);
        let asset = library.asset(id as usize);
        assert!(
            asset.native.is_none(),
            "must not create a second CPU payload"
        );
        let bytes = rgba8_payload_bytes(asset).expect("complete RGBA8 mip chain");
        assert_eq!(
            bytes,
            (0..crate::textures::TEXTURE_MIP_LEVELS)
                .map(|mip| {
                    let side = (crate::textures::TEXTURE_SIZE >> mip).max(1) as u64;
                    side * side * 4
                })
                .sum::<u64>()
        );
        assert!(library.set_native_rgba_enabled(id, false));
        assert_eq!(rgba8_payload_bytes(library.asset(id as usize)), None);
        assert!(library.set_native_rgba_enabled(id, true));
        assert!(library.replace_layer(id as usize, &[0, 255, 0, 255], 1, 1));
        assert_eq!(rgba8_payload_bytes(library.asset(id as usize)), Some(bytes));
    }

    #[test]
    #[ignore = "requires hardware GPU with default low-tier sampled texture limit"]
    fn native_rgba8_limited_device_avoids_duplicate_gpu_upload() {
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .expect("hardware GPU adapter");
        assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            ..Default::default()
        }))
        .expect("default-limit GPU device");
        assert!(
            !crate::resources::texture_descriptor_table::supports_native_material_sampling(&device),
            "this test requires default limits below fixed native material sampling"
        );
        let mut color = TextureLibrary::with_white_layer();
        let data = TextureLibrary::with_white_layer();
        let id = color.push("low-tier-rgba".into(), &[255, 0, 0, 255], 1, 1);
        assert!(rgba8_payload_bytes(color.asset(id as usize)).is_some());
        let mut pools = PhysicalTexturePools::default();
        let updates = pools.sync(&device, &queue, &color, &data);
        assert_eq!(updates.uploaded_textures, 0);
        assert_eq!(pools.pool_count(), 0);
        assert!(pools.location(TextureRole::Color, id).is_none());
        assert_eq!(pools.reserved_bytes(), 0);
    }

    #[test]
    #[ignore = "requires hardware GPU"]
    fn native_rgba8_residency_upload_hot_reload_and_retirement_gpu() {
        use wgpu::{BufferDescriptor, BufferUsages, MapMode, PollType, TexelCopyBufferInfo};
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .expect("hardware GPU adapter");
        assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
        assert!(adapter.limits().max_sampled_textures_per_shader_stage >= 48);
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_limits: graphon_gfx::desktop_limits(&adapter),
            ..Default::default()
        }))
        .expect("GPU device");
        assert!(
            crate::resources::texture_descriptor_table::supports_native_material_sampling(&device)
        );
        let mut color = TextureLibrary::with_white_layer();
        let mut data = TextureLibrary::with_white_layer();
        let color_id = color.push("procedural-red".into(), &[255, 32, 16, 255], 1, 1);
        let data_id = data.push("procedural-data".into(), &[64, 128, 255, 255], 1, 1);
        let mut pools = PhysicalTexturePools::default();
        let initial = pools.sync(&device, &queue, &color, &data);
        assert_eq!(initial.uploaded_textures, 2);
        assert!(color.asset(color_id as usize).native.is_none());
        let color_location = pools.location(TextureRole::Color, color_id).unwrap();
        let data_location = pools.location(TextureRole::Data, data_id).unwrap();
        assert_eq!(color_location.format, TextureFormat::Rgba8UnormSrgb);
        assert_eq!(data_location.format, TextureFormat::Rgba8Unorm);
        assert_ne!(color_location.pool, data_location.pool);

        fn read_first_pixel(
            device: &Device,
            queue: &Queue,
            pools: &PhysicalTexturePools,
            location: PhysicalTextureLocation,
        ) -> [u8; 4] {
            let buffer = device.create_buffer(&BufferDescriptor {
                label: Some("native RGBA8 GPU readback"),
                size: (crate::textures::TEXTURE_SIZE * crate::textures::TEXTURE_SIZE * 4) as u64,
                usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let texture = &pools.pools[location.pool as usize]
                .as_ref()
                .unwrap()
                .texture;
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("native RGBA8 readback encoder"),
            });
            encoder.copy_texture_to_buffer(
                TexelCopyTextureInfo {
                    texture,
                    mip_level: 0,
                    origin: Origin3d {
                        x: 0,
                        y: 0,
                        z: location.layer,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                TexelCopyBufferInfo {
                    buffer: &buffer,
                    layout: TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(crate::textures::TEXTURE_SIZE * 4),
                        rows_per_image: Some(crate::textures::TEXTURE_SIZE),
                    },
                },
                Extent3d {
                    width: crate::textures::TEXTURE_SIZE,
                    height: crate::textures::TEXTURE_SIZE,
                    depth_or_array_layers: 1,
                },
            );
            queue.submit([encoder.finish()]);
            let slice = buffer.slice(..);
            let (tx, rx) = std::sync::mpsc::channel();
            slice.map_async(MapMode::Read, move |result| tx.send(result).unwrap());
            device.poll(PollType::wait_indefinitely()).unwrap();
            rx.recv().unwrap().unwrap();
            let mapped = slice.get_mapped_range().unwrap();
            let pixel: [u8; 4] = mapped[..4].try_into().unwrap();
            drop(mapped);
            buffer.unmap();
            pixel
        }

        assert_eq!(
            read_first_pixel(&device, &queue, &pools, color_location),
            [255, 32, 16, 255]
        );
        assert_eq!(
            read_first_pixel(&device, &queue, &pools, data_location),
            [64, 128, 255, 255]
        );
        let revision = pools.view_revision();
        assert!(color.replace_layer(color_id as usize, &[0, 255, 0, 255], 1, 1));
        let updated = pools.sync_dirty(&device, &queue, &color, &data, &[color_id as usize], &[]);
        assert_eq!(updated.uploaded_textures, 1);
        assert_eq!(
            pools.location(TextureRole::Color, color_id),
            Some(color_location)
        );
        assert_eq!(pools.view_revision(), revision);
        assert_eq!(
            read_first_pixel(&device, &queue, &pools, color_location),
            [0, 255, 0, 255]
        );
        assert!(color.set_native_rgba_enabled(color_id, false));
        pools.sync_dirty(&device, &queue, &color, &data, &[color_id as usize], &[]);
        assert!(pools.location(TextureRole::Color, color_id).is_none());
        assert_eq!(
            pools.location(TextureRole::Data, data_id),
            Some(data_location)
        );
        assert!(color.set_native_rgba_enabled(color_id, true));
        pools.sync_dirty(&device, &queue, &color, &data, &[color_id as usize], &[]);
        let restored = pools.location(TextureRole::Color, color_id).unwrap();
        assert_eq!(restored.format, TextureFormat::Rgba8UnormSrgb);
        assert_eq!(
            read_first_pixel(&device, &queue, &pools, restored),
            [0, 255, 0, 255]
        );
    }

    #[test]
    #[ignore = "requires hardware BC-capable GPU"]
    fn native_bc_pools_gpu_upload_and_reimport() {
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .expect("GPU adapter");
        assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
        assert!(adapter
            .features()
            .contains(wgpu::Features::TEXTURE_COMPRESSION_BC));
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features: wgpu::Features::TEXTURE_COMPRESSION_BC,
            ..Default::default()
        }))
        .expect("BC-capable device");
        let mut color = TextureLibrary::with_white_layer();
        let data = TextureLibrary::with_white_layer();
        let base = vec![
            255u8;
            (crate::textures::TEXTURE_SIZE * crate::textures::TEXTURE_SIZE * 4) as usize
        ];
        let id = color.push(
            "physical-bc".into(),
            &base,
            crate::textures::TEXTURE_SIZE,
            crate::textures::TEXTURE_SIZE,
        );
        assert!(color.set_native_rgba_enabled(id, false));
        color
            .set_native_texture(id, Some(image(NativeTextureFormat::Bc1, true)))
            .unwrap();
        let mut pools = PhysicalTexturePools::default();
        let stats = pools.sync(&device, &queue, &color, &data);
        assert_eq!(stats.uploaded_textures, 1);
        let first = pools
            .location(TextureRole::Color, id)
            .expect("physical BC1 resident");
        assert_eq!(first.format, TextureFormat::Bc1RgbaUnormSrgb);
        assert_eq!(first.layer, 0);
        assert!(pools.view(first.pool).is_some());
        // Unchanged frame does not reupload, and the same logical ID
        // survives a hot-reimport without descriptor churn.
        assert_eq!(
            pools.sync(&device, &queue, &color, &data).uploaded_textures,
            0
        );
        color
            .set_native_texture(id, Some(image(NativeTextureFormat::Bc1, true)))
            .unwrap();
        let stats = pools.sync_dirty(&device, &queue, &color, &data, &[id as usize], &[]);
        assert_eq!(stats.uploaded_textures, 1);
        assert_eq!(pools.location(TextureRole::Color, id), Some(first));
        // Reimport in another physical format migrates the logical mapping.
        color
            .set_native_texture(id, Some(image(NativeTextureFormat::Bc5, false)))
            .unwrap();
        pools.sync_dirty(&device, &queue, &color, &data, &[id as usize], &[]);
        let after = pools.location(TextureRole::Color, id).unwrap();
        assert_eq!(after.format, TextureFormat::Bc5RgUnorm);
        assert!(pools.view(after.pool).is_some());
        assert_eq!(pools.pool_count(), 1);
        // Retirement releases native allocation but leaves the RGBA fallback.
        color.set_native_texture(id, None).unwrap();
        pools.sync_dirty(&device, &queue, &color, &data, &[id as usize], &[]);
        assert!(pools.location(TextureRole::Color, id).is_none());
        assert_eq!(pools.pool_count(), 0);
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    }

    #[test]
    #[ignore = "requires hardware BC-capable GPU"]
    fn native_pool_shrink_preserves_live_layers_and_invalidates_views() {
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .expect("hardware GPU adapter");
        assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
        assert!(adapter
            .features()
            .contains(wgpu::Features::TEXTURE_COMPRESSION_BC));
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features: wgpu::Features::TEXTURE_COMPRESSION_BC,
            ..Default::default()
        }))
        .expect("BC-capable device");
        let mut color = TextureLibrary::with_white_layer();
        let data = TextureLibrary::with_white_layer();
        let white = vec![
            255u8;
            (crate::textures::TEXTURE_SIZE * crate::textures::TEXTURE_SIZE * 4)
                as usize
        ];
        let mut ids = Vec::new();
        for index in 0..8 {
            let id = color.push(
                format!("physical-bc-shrink-{index}"),
                &white,
                crate::textures::TEXTURE_SIZE,
                crate::textures::TEXTURE_SIZE,
            );
            assert!(color.set_native_rgba_enabled(id, false));
            color
                .set_native_texture(id, Some(image(NativeTextureFormat::Bc1, false)))
                .unwrap();
            ids.push(id);
        }
        let mut pools = PhysicalTexturePools::default();
        assert_eq!(
            pools.sync(&device, &queue, &color, &data).uploaded_textures,
            8
        );
        let location = pools.location(TextureRole::Color, ids[0]).unwrap();
        let capacity_bytes = pools.reserved_bytes();
        let view_revision = pools.view_revision();
        for &id in &ids[1..] {
            color.set_native_texture(id, None).unwrap();
        }
        let dirty: Vec<usize> = ids[1..].iter().map(|id| *id as usize).collect();
        pools.sync_dirty(&device, &queue, &color, &data, &dirty, &[]);
        assert_eq!(pools.location(TextureRole::Color, ids[0]), Some(location));
        assert_eq!(pools.pool_count(), 1);
        assert!(pools.reserved_bytes() < capacity_bytes);
        assert!(pools.view_revision() > view_revision);
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    }
}
