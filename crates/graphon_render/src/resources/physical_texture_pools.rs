//! Physical GPU texture-array pools. This stage preserves native .gtex blocks
//! without changing the Shader Graph's legacy RGBA8 descriptor contract.
//! The logical->physical map is deliberately explicit so the next descriptor
//! table stage can consume it without reassigning material texture IDs.

use std::collections::BTreeSet;

use crate::textures::{NativeTextureFormat, NativeTexturePayload, TextureLibrary};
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

    fn max_capacity(&self, image: &NativeTexturePayload, device: &Device) -> u32 {
        (MAX_POOL_BYTES / image.encoded_bytes().max(1))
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
        image: &NativeTexturePayload,
    ) -> (u32, u32) {
        let limit = key.max_capacity(image, device);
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
        let native = library.asset(index).native.as_ref();
        let Some(image) = native.filter(|image| Self::supports(device, image)) else {
            self.release(prior);
            stats.fallback_textures += usize::from(native.is_some());
            return;
        };
        let key = PoolKey::from_native(role, image);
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
            self.acquire(device, queue, key, image)
        };
        let entry = self.pools[pool as usize]
            .as_ref()
            .expect("physical pool upload destination");
        stats.uploaded_bytes += entry.upload(queue, layer, image);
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
