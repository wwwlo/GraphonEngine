//! Native GPU texture-array pools for original .gtex mip blocks and existing
//! decoded RGBA8 mip chains. Descriptor IDs never depend on physical location,
//! and native RGBA8 uploads borrow the current CPU pixels without cloning them.

use crate::textures::GrassMode;
use std::collections::{BTreeMap, BTreeSet};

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
    pub evicted_pools: usize,
    pub promoted_pools: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PoolKey {
    /// Number of consecutive physical slices in one allocator slot.
    slices: u32,
    role: TextureRole,
    pub(super) format: TextureFormat,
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
            slices: 1,
            role,
            format,
            width,
            height,
            mip_count: image.mips.len() as u32,
        }
    }

    fn rgba8(role: TextureRole) -> Self {
        Self {
            slices: 1,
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

    fn scalar(
        role: TextureRole,
        image: &crate::scalar_texture::ScalarTexture,
        device: &Device,
    ) -> Option<Self> {
        // A non-array R8 color asset keeps the historical grayscale RGB material
        // interpretation. An R16 or an array must never be resampled to RGBA8.
        if (image.format != TextureFormat::R16Unorm && !image.array)
            || !super::texture_descriptor_table::supports_native_material_sampling(device)
            || image.layers == 0
            || image.layers > device.limits().max_texture_array_layers
            || image.width.max(image.height) > device.limits().max_texture_dimension_2d
            || (image.format == TextureFormat::R16Unorm
                && !device
                    .features()
                    .contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM))
        {
            return None;
        }
        Some(Self {
            role,
            slices: image.layers,
            format: image.format,
            width: image.width,
            height: image.height,
            mip_count: image.levels.len() as u32,
        })
    }

    fn max_capacity(&self, encoded_bytes: u64, device: &Device) -> u32 {
        (MAX_POOL_BYTES / encoded_bytes.max(1))
            .max(1)
            .min(u64::from(
                device.limits().max_texture_array_layers / self.slices,
            )) as u32
    }
}

struct PhysicalPool {
    key: PoolKey,
    texture: Option<Texture>,
    view: Option<TextureView>,
    capacity: u32,
    next_layer: u32,
    free: BTreeSet<u32>,
    in_use: u32,
    /// Set only after a candidate was committed to fallback or evicted.
    fallback_committed: bool,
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
                    depth_or_array_layers: capacity * key.slices,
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
            texture: Some(texture),
            view: Some(view),
            capacity: 1,
            next_layer: 0,
            free: BTreeSet::new(),
            in_use: 0,
            fallback_committed: false,
        }
    }

    /// Metadata-only candidate: no VRAM is allocated until slot arbitration.
    fn new_virtual(key: PoolKey) -> Self {
        Self {
            key,
            texture: None,
            view: None,
            capacity: 1,
            next_layer: 0,
            free: BTreeSet::new(),
            in_use: 0,
            fallback_committed: false,
        }
    }

    fn activate(&mut self, device: &Device) -> bool {
        if self.texture.is_some() {
            return false;
        }
        let (texture, view) = Self::create_texture(device, self.key, self.capacity);
        self.texture = Some(texture);
        self.view = Some(view);
        self.fallback_committed = false;
        true
    }

    fn deactivate(&mut self) -> bool {
        if self.texture.take().is_none() {
            return false;
        }
        self.view = None;
        self.fallback_committed = true;
        true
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
            if let Some(old_texture) = self.texture.as_ref() {
                let (new_texture, new_view) = Self::create_texture(device, self.key, capacity);
                let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("physical texture pool GPU migration"),
                });
                for mip in 0..self.key.mip_count {
                    encoder.copy_texture_to_texture(
                        TexelCopyTextureInfo {
                            texture: old_texture,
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
                            width: (self.key.width >> mip)
                                .max(1)
                                .next_multiple_of(self.key.format.block_dimensions().0),
                            height: (self.key.height >> mip)
                                .max(1)
                                .next_multiple_of(self.key.format.block_dimensions().1),
                            depth_or_array_layers: self.capacity * self.key.slices,
                        },
                    );
                }
                queue.submit([encoder.finish()]);
                self.texture = Some(new_texture);
                self.view = Some(new_view);
            }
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
    fn shrink_to_fit(&mut self, device: &Device, queue: &Queue, trimmed: bool) -> bool {
        if self.in_use == 0 {
            return false;
        }
        let capacity = self.next_layer.max(1).next_power_of_two();
        if capacity >= self.capacity || (!trimmed && capacity > self.capacity / 4) {
            return false;
        }
        if self.texture.is_none() {
            // Evicted pools retain only metadata. Shrink that metadata too,
            // otherwise promotion could reserve a large, mostly empty array.
            self.capacity = capacity;
            return false; // no TextureView change to invalidate
        }
        let (new_texture, new_view) = Self::create_texture(device, self.key, capacity);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("physical texture pool shrink migration"),
        });
        let (block_width, block_height) = self.key.format.block_dimensions();
        for mip in 0..self.key.mip_count {
            encoder.copy_texture_to_texture(
                TexelCopyTextureInfo {
                    texture: self.texture.as_ref().expect("resident pool"),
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
                    width: (self.key.width >> mip).max(1).next_multiple_of(block_width),
                    height: (self.key.height >> mip)
                        .max(1)
                        .next_multiple_of(block_height),
                    depth_or_array_layers: self.next_layer * self.key.slices,
                },
            );
        }
        queue.submit([encoder.finish()]);
        self.texture = Some(new_texture);
        self.view = Some(new_view);
        self.capacity = capacity;
        true
    }

    fn bytes_reserved(&self) -> u64 {
        if self.texture.is_none() {
            return 0;
        }
        // Size includes every mip, including the minimum one-block BC levels.
        let (bw, bh, block_bytes) = match self.key.format {
            TextureFormat::R8Unorm => (1, 1, 1),
            TextureFormat::R16Unorm => (1, 1, 2),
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
            * u64::from(self.key.slices)
    }

    fn upload_scalar(
        &self,
        queue: &Queue,
        slot: u32,
        scalar: &crate::scalar_texture::ScalarTexture,
    ) -> u64 {
        debug_assert_eq!(self.key.slices, scalar.layers);
        let texture = self
            .texture
            .as_ref()
            .expect("resident scalar material pool");
        for (mip, bytes) in scalar.levels.iter().enumerate() {
            let w = (scalar.width >> mip).max(1);
            let h = (scalar.height >> mip).max(1);
            queue.write_texture(
                TexelCopyTextureInfo {
                    texture,
                    mip_level: mip as u32,
                    origin: Origin3d {
                        x: 0,
                        y: 0,
                        z: slot * self.key.slices,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                bytes,
                TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(w * scalar.bytes_per_sample() as u32),
                    rows_per_image: Some(h),
                },
                Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: scalar.layers,
                },
            );
        }
        scalar.levels.iter().map(|bytes| bytes.len() as u64).sum()
    }

    fn upload(&self, queue: &Queue, layer: u32, image: &NativeTexturePayload) -> u64 {
        let (block_width, block_height, block_bytes) = image.format.block_layout();
        for (mip, level) in image.mips.iter().enumerate() {
            queue.write_texture(
                TexelCopyTextureInfo {
                    texture: self.texture.as_ref().expect("resident pool"),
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
                    width: level.width.next_multiple_of(block_width),
                    height: level.height.next_multiple_of(block_height),
                    depth_or_array_layers: 1,
                },
            );
        }
        image.encoded_bytes()
    }

    /// Reuse the RGBA8 bytes already held by TextureLibrary. This uploads
    /// exactly the existing mip chain, with no second CPU-side image cache
    /// and without an intermediate staging image.
    fn upload_rgba(&self, queue: &Queue, layer: u32, asset: &TextureAsset) -> u64 {
        upload_rgba_chain(
            queue,
            self.texture.as_ref().expect("resident pool"),
            layer,
            asset,
        )
    }
}

/// Validate before reusing a resident view or assembling a different slice order.
/// A material fallback/thumbnail is not an equivalent Free Graph image.
pub(super) fn sampled_view_key(
    device: &Device,
    dimension: TextureViewDimension,
    layers: &[(TextureRole, &TextureAsset)],
) -> Result<PoolKey, String> {
    let mut common = None;
    for &(role, asset) in layers {
        let key =
            if asset.graph_texture.is_some() || asset.scalar.is_some() || asset.is_grass_plane() {
                return Err(format!("{} requires its own typed view", asset.name));
            } else if let Some(image) = asset.native.as_deref() {
                if !PhysicalTexturePools::supports(device, image) {
                    return Err(format!("{}: unsupported native format", asset.name));
                }
                PoolKey::from_native(role, image)
            } else if rgba8_payload_bytes(asset).is_some() {
                PoolKey::rgba8(role)
            } else {
                return Err(format!("{}: no original image data", asset.name));
            };
        if common.is_some_and(|first| first != key) {
            return Err(format!(
                "{}: incompatible layer format, role, size or mip count",
                asset.name
            ));
        }
        if matches!(
            dimension,
            TextureViewDimension::Cube | TextureViewDimension::CubeArray
        ) && key.width != key.height
        {
            return Err(format!("{}: cube faces must be square", asset.name));
        }
        common = Some(key);
    }
    common.ok_or_else(|| "empty layer list".to_owned())
}

pub(super) fn assemble_sampled_view(
    device: &Device,
    queue: &Queue,
    dimension: TextureViewDimension,
    layers: &[(TextureRole, &TextureAsset)],
    key: PoolKey,
) -> (Texture, TextureView, u64) {
    let mut pool = PhysicalPool::new_virtual(key);
    pool.capacity = layers.len() as u32;
    pool.activate(device);
    for (index, (_, asset)) in layers.iter().enumerate() {
        if let Some(image) = asset.native.as_deref() {
            pool.upload(queue, index as u32, image);
        } else {
            pool.upload_rgba(queue, index as u32, asset);
        }
    }
    let bytes = pool.bytes_reserved();
    let texture = pool.texture.unwrap();
    let view = texture.create_view(&TextureViewDescriptor {
        dimension: Some(dimension),
        ..Default::default()
    });
    (texture, view, bytes)
}

fn valid_range(dimension: TextureViewDimension, count: usize, width: u32, height: u32) -> bool {
    match dimension {
        TextureViewDimension::D2 => count == 1,
        TextureViewDimension::D2Array => count > 0,
        TextureViewDimension::Cube => count == 6 && width == height,
        TextureViewDimension::CubeArray => count > 0 && count % 6 == 0 && width == height,
        _ => false,
    }
}

/// Slot zero of each role uses the same physical format, residency and mip
/// uploader as dynamically ranked slots. Its dense layer assignment is owned
/// by the descriptor table, so a change of owner invalidates the slice.
pub(super) struct IndexedPool {
    pool: PhysicalPool,
    owners: Vec<Option<(usize, u64)>>,
}
impl IndexedPool {
    pub(super) fn new(role: TextureRole) -> Self {
        Self {
            pool: PhysicalPool::new_virtual(PoolKey::rgba8(role)),
            owners: Vec::new(),
        }
    }
    pub(super) fn resize(&mut self, device: &Device, count: usize) -> bool {
        let count = count.min(device.limits().max_texture_array_layers as usize);
        if count == self.owners.len() {
            return false;
        }
        self.pool.deactivate();
        self.owners = vec![None; count];
        self.pool.capacity = count as u32;
        self.pool.in_use = count as u32;
        self.pool.next_layer = count as u32;
        if count > 0 {
            self.pool.activate(device);
        }
        true
    }
    pub(super) fn sampled_view(
        &self,
        first: u32,
        layers: &[(TextureRole, u32, u64)],
        dimension: TextureViewDimension,
    ) -> Option<TextureView> {
        if !valid_range(
            dimension,
            layers.len(),
            self.pool.key.width,
            self.pool.key.height,
        ) {
            return None;
        }
        for (i, &(role, id, generation)) in layers.iter().enumerate() {
            if role != self.pool.key.role
                || generation == 0
                || self.owners.get(first as usize + i) != Some(&Some((id as usize, generation)))
            {
                return None;
            }
        }
        Some(
            self.pool
                .texture
                .as_ref()?
                .create_view(&TextureViewDescriptor {
                    dimension: Some(dimension),
                    base_array_layer: first,
                    array_layer_count: Some(layers.len() as u32),
                    ..Default::default()
                }),
        )
    }
    pub(super) fn capacity(&self) -> u32 {
        self.owners.len() as u32
    }
    pub(super) fn view(&self) -> Option<&TextureView> {
        self.pool.view.as_ref()
    }
    #[cfg(test)]
    pub(super) fn texture(&self) -> &Texture {
        self.pool.texture.as_ref().unwrap()
    }
    pub(super) fn owner(&self, layer: u32) -> Option<(usize, u64)> {
        self.owners.get(layer as usize).copied().flatten()
    }
    pub(super) fn upload(
        &mut self,
        queue: &Queue,
        library: &TextureLibrary,
        logical: usize,
        layer: u32,
    ) -> u64 {
        let Some(owner) = self.owners.get_mut(layer as usize) else {
            return 0;
        };
        let identity = (logical, library.generation(logical));
        if *owner == Some(identity) {
            return 0;
        }
        let asset = library.asset(logical);
        let asset = if asset.is_grass_plane()
            || asset
                .scalar
                .as_ref()
                .is_some_and(|s| s.array || s.format == TextureFormat::R16Unorm)
        {
            // Neither precision nor individual slices fit in the indexed pool.
            // Never put a converted first layer in the table for such an asset.
            log::warn!(
                "material texture '{}': required native planes unavailable (adapter features, limits or pool budget); using missing texture",
                asset.name
            );
            library.asset(crate::textures::MISSING_TEXTURE_LAYER as usize)
        } else {
            asset
        };
        if asset.rgba.is_empty() {
            *owner = None;
            return 0;
        }
        let bytes = self.pool.upload_rgba(queue, layer, asset);
        *owner = Some(identity);
        bytes
    }
}

pub(super) fn upload_rgba_chain(
    queue: &Queue,
    texture: &Texture,
    layer: u32,
    asset: &TextureAsset,
) -> u64 {
    std::iter::once(&asset.rgba)
        .chain(asset.mips.iter())
        .enumerate()
        .map(|(level, bytes)| {
            let side = (crate::textures::TEXTURE_SIZE >> level).max(1);
            super::FrameResources::write_layer_level(
                queue,
                texture,
                layer,
                level as u32,
                side,
                side,
                bytes,
            )
        })
        .sum()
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
/// Shader Graph. The descriptor table owns the indexed physical slots.
#[derive(Default)]
pub struct PhysicalTexturePools {
    pools: Vec<Option<PhysicalPool>>,
    color: Vec<LogicalState>,
    data: Vec<LogicalState>,
    // Sparse by logical ID; true is an array, false is native-only scalar D2.
    // Keep source shape even when the pool is evicted or shares identical single-layer storage.
    native_scalar_shapes: BTreeMap<(TextureRole, usize), bool>,
    // Membership is independent of GPU residency. None means a tagged
    // primary whose logical companion was retired, replaced or malformed.
    grass_pairs: BTreeMap<(TextureRole, usize), (GrassMode, Option<(u32, u64)>)>,
    /// Advances when any pool is created, removed, or its TextureView changes.
    view_revision: u64,
    /// A release happened; check for fragmentation only at this event.
    pending_shrink: bool,
    trimmed_roles: [bool; 2],
    /// Changed logical candidates awaiting their next physical upload.
    pending_color_uploads: BTreeSet<usize>,
    pending_data_uploads: BTreeSet<usize>,
    evictions_total: u64,
    promotions_total: u64,
}

impl PhysicalTexturePools {
    fn note_material_shape(&mut self, role: TextureRole, library: &TextureLibrary, index: usize) {
        let asset = library.asset(index);
        if let Some(image) = asset
            .scalar
            .as_ref()
            .filter(|image| image.array || image.format == TextureFormat::R16Unorm)
        {
            self.native_scalar_shapes.insert((role, index), image.array);
        } else {
            self.native_scalar_shapes.remove(&(role, index));
        }
        if let Some(mode) = library.asset(index).grass_mode() {
            let companion = library
                .grass_binding(index)
                .filter(|(binding_mode, id)| {
                    *binding_mode == mode && *id as usize != index && role == TextureRole::Color
                })
                .map(|(_, id)| (id, library.generation(id as usize)));
            self.grass_pairs.insert((role, index), (mode, companion));
        } else {
            self.grass_pairs.remove(&(role, index));
        }
    }

    /// The indexed-only tier allocates no native candidates. Remember the
    /// compound primaries and native-only scalar shapes anyway, so descriptor diagnostics fail
    /// closed and the indexed upload publishes only the missing-texture image.
    pub(super) fn note_indexed_grass(
        &mut self,
        role: TextureRole,
        library: &TextureLibrary,
        dirty: Option<&[usize]>,
    ) {
        if let Some(ids) = dirty {
            for &id in ids {
                if id < library.len() {
                    self.note_material_shape(role, library, id);
                }
            }
        } else {
            self.grass_pairs.retain(|&(r, _), _| r != role);
            self.native_scalar_shapes.retain(|&(r, _), _| r != role);
            for id in 0..library.len() {
                let asset = library.asset(id);
                if asset.grass_mode().is_some() || asset.scalar.is_some() {
                    self.note_material_shape(role, library, id);
                }
            }
        }
    }

    pub(super) fn native_scalar_array_shape(&self, role: TextureRole, id: usize) -> Option<bool> {
        self.native_scalar_shapes.get(&(role, id)).copied()
    }

    pub(super) fn grass_pair(
        &self,
        role: TextureRole,
        id: usize,
    ) -> Option<(GrassMode, Option<(u32, u64)>)> {
        self.grass_pairs.get(&(role, id)).copied()
    }

    pub(super) fn grass_dirty(&self, role: TextureRole, ids: &[usize]) -> bool {
        !ids.is_empty()
            && self
                .grass_pairs
                .iter()
                .any(|(&(r, primary), &(_, companion))| {
                    r == role
                        && (ids.contains(&primary)
                            || companion.is_some_and(|(id, _)| ids.contains(&(id as usize))))
                })
    }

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

    /// Includes metadata-only candidates that have no GPU allocation.
    /// Slot selection uses this view, so overflow candidates remain eligible
    /// for promotion without forcing permanent native residency.
    pub fn candidate_location(
        &self,
        role: TextureRole,
        logical_id: u32,
    ) -> Option<PhysicalTextureLocation> {
        let LogicalState::Native { pool, layer, .. } =
            *self.state(role).get(logical_id as usize)?
        else {
            return None;
        };
        let entry = self.pools.get(pool as usize)?.as_ref()?;
        Some(PhysicalTextureLocation {
            pool,
            layer: layer * entry.key.slices,
            format: entry.key.format,
            width: entry.key.width,
            height: entry.key.height,
            mip_count: entry.key.mip_count,
        })
    }

    /// Identity survives pool eviction and migration to the indexed fallback.
    pub(super) fn logical_generation(&self, role: TextureRole, id: usize) -> u64 {
        self.state(role)
            .get(id)
            .copied()
            .unwrap_or_default()
            .generation()
    }

    pub(super) fn resident_generation(&self, role: TextureRole, id: u32) -> Option<u64> {
        self.location(role, id)?;
        Some(self.state(role).get(id as usize)?.generation())
    }

    pub fn location(&self, role: TextureRole, logical_id: u32) -> Option<PhysicalTextureLocation> {
        let loc = self.candidate_location(role, logical_id)?;
        self.view(loc.pool).map(|_| loc)
    }

    pub fn view(&self, pool_id: u32) -> Option<&TextureView> {
        self.pools
            .get(pool_id as usize)?
            .as_ref()
            .and_then(|pool| pool.view.as_ref())
    }

    pub(super) fn slices_per_asset(&self, pool: u32) -> u32 {
        self.pools[pool as usize]
            .as_ref()
            .expect("live texture pool")
            .key
            .slices
    }

    /// Share the complete native array with a free graph, including every mip.
    pub(super) fn sampled_scalar_view(
        &self,
        role: TextureRole,
        id: u32,
        generation: u64,
        dim: TextureViewDimension,
        slices: u32,
    ) -> Option<TextureView> {
        if self.resident_generation(role, id)? != generation {
            return None;
        }
        let loc = self.location(role, id)?;
        if self.slices_per_asset(loc.pool) != slices
            || !matches!(loc.format, TextureFormat::R8Unorm | TextureFormat::R16Unorm)
        {
            return None;
        }
        let entry = self.pools[loc.pool as usize].as_ref()?;
        Some(entry.texture.as_ref()?.create_view(&TextureViewDescriptor {
            label: Some("Shader Graph resident scalar asset"),
            dimension: Some(dim),
            base_array_layer: loc.layer,
            array_layer_count: Some(slices),
            mip_level_count: Some(loc.mip_count),
            ..Default::default()
        }))
    }

    /// Expose an already resident material asset as a native standalone
    /// TextureView for Post/Sky/Free Shader Graph, without decoding,
    /// copying or allocating a second texture. One logical 2D asset
    /// corresponds to exactly one physical array slice; its full mip chain
    /// and original BC/HDR texture format remain intact.
    ///
    /// The caller must invalidate its BindGroup when view_revision changes:
    /// growing/retiring a physical pool may replace its backing texture.
    pub fn sampled_layer_view(
        &self,
        role: TextureRole,
        logical_id: u32,
        dimension: TextureViewDimension,
    ) -> Option<TextureView> {
        let generation = self.state(role).get(logical_id as usize)?.generation();
        self.sampled_layers_view(&[(role, logical_id, generation)], dimension)
    }

    /// A view cannot reorder slices or span backing textures. Validate the entire
    /// range against the requesting library before exposing any of its pixels.
    pub(super) fn sampled_layers_view(
        &self,
        layers: &[(TextureRole, u32, u64)],
        dimension: TextureViewDimension,
    ) -> Option<TextureView> {
        let &(role, id, _) = layers.first()?;
        let location = self.location(role, id)?;
        if self.slices_per_asset(location.pool) != 1
            || !valid_range(dimension, layers.len(), location.width, location.height)
        {
            return None;
        }
        for (offset, &(kind, index, generation)) in layers.iter().enumerate() {
            let LogicalState::Native {
                pool,
                layer,
                generation: resident,
            } = *self.state(kind).get(index as usize)?
            else {
                return None;
            };
            let expected = location.layer.checked_add(u32::try_from(offset).ok()?)?;
            if generation == 0
                || resident != generation
                || kind != role
                || pool != location.pool
                || layer != expected
            {
                return None;
            }
        }
        let texture = self
            .pools
            .get(location.pool as usize)?
            .as_ref()?
            .texture
            .as_ref()?;
        Some(texture.create_view(&TextureViewDescriptor {
            label: Some("Shader Graph native physical texture layer"),
            dimension: Some(dimension),
            base_mip_level: 0,
            mip_level_count: Some(location.mip_count),
            base_array_layer: location.layer,
            array_layer_count: Some(u32::try_from(layers.len()).ok()?),
            ..Default::default()
        }))
    }

    pub fn view_revision(&self) -> u64 {
        self.view_revision
    }

    pub fn pool_count(&self) -> usize {
        self.pools
            .iter()
            .flatten()
            .filter(|pool| pool.view.is_some())
            .count()
    }

    pub fn reserved_bytes(&self) -> u64 {
        self.pools
            .iter()
            .flatten()
            .map(PhysicalPool::bytes_reserved)
            .sum()
    }

    /// On-demand diagnostic queries; never traversed by frame preparation.
    pub fn resident_texture_count(&self) -> usize {
        self.pools
            .iter()
            .flatten()
            .filter(|pool| pool.view.is_some())
            .map(|pool| pool.in_use as usize)
            .sum()
    }

    pub fn unresident_candidate_count(&self) -> usize {
        self.pools
            .iter()
            .flatten()
            .filter(|pool| pool.view.is_none() && pool.in_use != 0)
            .count()
    }

    pub fn unused_capacity_bytes(&self) -> u64 {
        self.pools
            .iter()
            .flatten()
            .filter(|pool| pool.view.is_some())
            .map(|pool| {
                pool.bytes_reserved()
                    .saturating_mul((pool.capacity - pool.in_use) as u64)
                    / pool.capacity as u64
            })
            .sum()
    }

    pub fn unaddressable_reserved_bytes(&self, selected: impl Fn(u32) -> bool) -> u64 {
        self.pools
            .iter()
            .enumerate()
            .filter(|(id, pool)| {
                !selected(*id as u32) && pool.as_ref().is_some_and(|p| p.view.is_some())
            })
            .filter_map(|(_, pool)| pool.as_ref().map(PhysicalPool::bytes_reserved))
            .sum()
    }

    pub fn lifecycle_totals(&self) -> (u64, u64) {
        (self.evictions_total, self.promotions_total)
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
                self.sync_one(device, queue, role, library, index, &mut stats, false);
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
                self.sync_one(
                    device,
                    queue,
                    TextureRole::Color,
                    colors,
                    index,
                    &mut stats,
                    false,
                );
            }
        }
        for index in data_ids.iter().copied() {
            if index < data.len() {
                self.sync_one(
                    device,
                    queue,
                    TextureRole::Data,
                    data,
                    index,
                    &mut stats,
                    false,
                );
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
        let trimmed = std::mem::take(&mut self.trimmed_roles);
        for pool in self.pools.iter_mut().flatten() {
            if pool.shrink_to_fit(device, queue, trimmed[pool.key.role as usize]) {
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
        self.grass_pairs
            .retain(|&(r, id), _| r != role || id < count);
        self.native_scalar_shapes
            .retain(|&(r, id), _| r != role || id < count);
        // A reimport can move the same logical ID through several formats
        // before unloading it. Reclaim growth in every pool of this role.
        self.pending_shrink = true;
        self.trimmed_roles[role as usize] = true;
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
                let was_resident = slot.as_ref().is_some_and(|entry| entry.view.is_some());
                *slot = None;
                if was_resident {
                    self.view_revision = self.view_revision.wrapping_add(1);
                }
            }
        }
    }

    fn acquire(
        &mut self,
        device: &Device,
        queue: &Queue,
        key: PoolKey,
        encoded_bytes: u64,
        deferred: bool,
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
            let new_pool = if deferred {
                PhysicalPool::new_virtual(key)
            } else {
                PhysicalPool::new(device, key)
            };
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
        if entry.view.is_some() && (created || old_capacity != entry.capacity) {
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
        deferred: bool,
    ) {
        let generation = library.generation(index);
        let states = self.states_mut(role);
        if states.len() <= index {
            states.resize(index + 1, LogicalState::Empty);
        }
        if states[index].generation() == generation && generation != 0 {
            return;
        }
        self.note_material_shape(role, library, index);
        let prior = std::mem::replace(
            &mut self.states_mut(role)[index],
            LogicalState::Fallback { generation },
        );
        let asset = library.asset(index);
        // Do not pay for an orphaned primary on e.g. a BC-capable device
        // lacking normalized 16-bit formats. Both planes need the same tier.
        if asset.is_grass_plane()
            && (role != TextureRole::Color
                || !super::texture_descriptor_table::supports_native_material_sampling(device)
                || !device
                    .features()
                    .contains(wgpu::Features::TEXTURE_COMPRESSION_BC)
                || ((asset.grass_mode() == Some(GrassMode::Ga24) || asset.scalar.is_some())
                    && !device
                        .features()
                        .contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM)))
        {
            self.release(prior);
            stats.fallback_textures += 1;
            return;
        }
        let source = asset.native.as_deref();
        let mut native = source.filter(|image| Self::supports(device, image));
        let hdr;
        if let (None, Some(image), Some(decode)) = (native, source, asset.hdr_fallback) {
            if matches!(
                image.format,
                NativeTextureFormat::Bc6hUfloat | NativeTextureFormat::Bc6hFloat
            ) && !device
                .features()
                .contains(wgpu::Features::TEXTURE_COMPRESSION_BC)
                && image.base_extent().0.max(image.base_extent().1)
                    <= device.limits().max_texture_dimension_2d
            {
                hdr = decode(image);
                if Self::supports(device, &hdr) {
                    native = Some(&hdr);
                    stats.fallback_textures += 1;
                    log::info!("{}: BC6H unavailable, using RGBA16F", asset.name);
                }
            }
        }
        // Native compressed payloads take precedence. Ordinary RGBA8
        // textures and decoded unsupported formats may use the same physical
        // descriptor path without retaining a duplicate CPU payload.
        // A bindless-capable but fixed-sampling-limited adapter still uses
        // the indexed physical slot. Avoid allocating a second copy.
        let rgba_bytes = (native.is_none()
            && !asset.is_grass_plane()
            && super::texture_descriptor_table::supports_native_material_sampling(device))
        .then(|| rgba8_payload_bytes(asset))
        .flatten();
        let scalar = asset
            .scalar
            .as_deref()
            .and_then(|image| PoolKey::scalar(role, image, device).map(|key| (key, image)));
        let (key, payload_bytes) = if let Some((key, image)) = scalar {
            (
                key,
                image.levels.iter().map(|bytes| bytes.len() as u64).sum(),
            )
        } else if let Some(image) = native {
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
            self.acquire(device, queue, key, payload_bytes, deferred)
        };
        if deferred {
            match role {
                TextureRole::Color => {
                    self.pending_color_uploads.insert(index);
                }
                TextureRole::Data => {
                    self.pending_data_uploads.insert(index);
                }
            }
            self.states_mut(role)[index] = LogicalState::Native {
                generation,
                pool,
                layer,
            };
            return;
        }
        if self.pools[pool as usize]
            .as_mut()
            .expect("allocated pool")
            .activate(device)
        {
            self.view_revision = self.view_revision.wrapping_add(1);
        }
        let entry = self.pools[pool as usize]
            .as_ref()
            .expect("physical pool upload destination");
        stats.uploaded_bytes += if let Some((_, image)) = scalar {
            entry.upload_scalar(queue, layer, image)
        } else if let Some(image) = native {
            entry.upload(queue, layer, image)
        } else {
            entry.upload_rgba(queue, layer, asset)
        };
        stats.uploaded_textures += 1;
        match role {
            TextureRole::Color => {
                self.pending_color_uploads.remove(&index);
            }
            TextureRole::Data => {
                self.pending_data_uploads.remove(&index);
            }
        }
        self.states_mut(role)[index] = LogicalState::Native {
            generation,
            pool,
            layer,
        };
    }

    /// Phase A: metadata-only pool membership for all logical textures.
    /// In particular, no GPU pool is constructed merely to rank its coverage.
    pub fn plan(
        &mut self,
        device: &Device,
        queue: &Queue,
        colors: &TextureLibrary,
        data: &TextureLibrary,
    ) {
        let mut unused = PhysicalPoolUpdates::default();
        for (role, library) in [(TextureRole::Color, colors), (TextureRole::Data, data)] {
            for index in 0..library.len() {
                self.sync_one(device, queue, role, library, index, &mut unused, true);
            }
            self.trim(role, library.len());
        }
        self.shrink_unused(device, queue);
    }

    /// Dirty variant: unchanged assets and their pool membership are never
    /// scanned, decoded or re-uploaded.
    pub fn plan_dirty(
        &mut self,
        device: &Device,
        queue: &Queue,
        colors: &TextureLibrary,
        data: &TextureLibrary,
        color_ids: &[usize],
        data_ids: &[usize],
    ) {
        let mut unused = PhysicalPoolUpdates::default();
        for &index in color_ids {
            if index < colors.len() {
                self.sync_one(
                    device,
                    queue,
                    TextureRole::Color,
                    colors,
                    index,
                    &mut unused,
                    true,
                );
            }
        }
        for &index in data_ids {
            if index < data.len() {
                self.sync_one(
                    device,
                    queue,
                    TextureRole::Data,
                    data,
                    index,
                    &mut unused,
                    true,
                );
            }
        }
        self.trim(TextureRole::Color, colors.len());
        self.trim(TextureRole::Data, data.len());
        self.shrink_unused(device, queue);
    }

    fn upload_planned_asset(
        &self,
        device: &Device,
        queue: &Queue,
        role: TextureRole,
        library: &TextureLibrary,
        index: usize,
    ) -> u64 {
        let LogicalState::Native { pool, layer, .. } = self.state(role)[index] else {
            return 0;
        };
        let asset = library.asset(index);
        let source = asset.native.as_deref();
        let mut native = source.filter(|image| Self::supports(device, image));
        let hdr;
        if let (None, Some(image), Some(decode)) = (native, source, asset.hdr_fallback) {
            if matches!(
                image.format,
                NativeTextureFormat::Bc6hUfloat | NativeTextureFormat::Bc6hFloat
            ) && !device
                .features()
                .contains(wgpu::Features::TEXTURE_COMPRESSION_BC)
                && image.base_extent().0.max(image.base_extent().1)
                    <= device.limits().max_texture_dimension_2d
            {
                hdr = decode(image);
                if Self::supports(device, &hdr) {
                    native = Some(&hdr);
                }
            }
        }
        let entry = self.pools[pool as usize].as_ref().expect("planned pool");
        if let Some(scalar) = asset.scalar.as_deref().filter(|_| {
            matches!(
                entry.key.format,
                TextureFormat::R8Unorm | TextureFormat::R16Unorm
            )
        }) {
            entry.upload_scalar(queue, layer, scalar)
        } else if let Some(image) = native {
            assert_eq!(entry.key, PoolKey::from_native(role, image));
            entry.upload(queue, layer, image)
        } else {
            assert_eq!(entry.key, PoolKey::rgba8(role));
            assert!(rgba8_payload_bytes(asset).is_some());
            entry.upload_rgba(queue, layer, asset)
        }
    }

    /// Phase B: allocate only addressable native pools. If a candidate was
    /// promoted, restore every live layer from the original asset payload.
    /// Otherwise touch only dirty layers of already resident pools.
    pub fn commit_selected(
        &mut self,
        device: &Device,
        queue: &Queue,
        colors: &TextureLibrary,
        data: &TextureLibrary,
        selected_color: &[u32],
        selected_data: &[u32],
    ) -> PhysicalPoolUpdates {
        let mut updates = PhysicalPoolUpdates::default();
        let mut activated = BTreeSet::new();
        for &id in selected_color.iter().chain(selected_data) {
            if let Some(pool) = self.pools.get_mut(id as usize).and_then(Option::as_mut) {
                let was_fallback = pool.fallback_committed;
                if pool.activate(device) {
                    activated.insert(id);
                    self.view_revision = self.view_revision.wrapping_add(1);
                    if was_fallback {
                        updates.promoted_pools += 1;
                        self.promotions_total = self.promotions_total.saturating_add(1);
                    }
                }
            }
        }
        for (role, library, slots) in [
            (TextureRole::Color, colors, selected_color),
            (TextureRole::Data, data, selected_data),
        ] {
            let selected: BTreeSet<u32> = slots.iter().copied().collect();
            let pending = match role {
                TextureRole::Color => &self.pending_color_uploads,
                TextureRole::Data => &self.pending_data_uploads,
            };
            // The common hot-reimport path only touches dirty IDs. A full
            // membership scan is required only when activating a pool,
            // because every existing layer then needs its source mip chain.
            let uploads: Vec<usize> = if activated.is_empty() {
                pending
                    .iter()
                    .copied()
                    .filter(|&index| {
                        matches!(self.state(role).get(index),
                        Some(LogicalState::Native { pool, .. }) if selected.contains(pool))
                    })
                    .collect()
            } else {
                self.state(role)
                    .iter()
                    .enumerate()
                    .filter_map(|(index, state)| match state {
                        LogicalState::Native { pool, .. }
                            if selected.contains(pool)
                                && (activated.contains(pool) || pending.contains(&index)) =>
                        {
                            Some(index)
                        }
                        _ => None,
                    })
                    .collect()
            };
            for index in uploads {
                updates.uploaded_bytes +=
                    self.upload_planned_asset(device, queue, role, library, index);
                updates.uploaded_textures += 1;
            }
        }
        // Overflow candidates need no pending byte uploads: activating a
        // previously virtual pool always restores every layer from original
        // asset blocks. Clear dirty IDs after publishing resident updates.
        self.pending_color_uploads.clear();
        self.pending_data_uploads.clear();
        updates.allocated_pools = self.pool_count();
        updates
    }

    /// Called after fallback bytes and replacement descriptors were queued.
    /// Old submissions and bind groups retain the old wgpu resources as long
    /// as they are in-flight; they no longer remain in the resident pool map.
    pub fn retire_unselected(&mut self, selected_color: &[u32], selected_data: &[u32]) -> usize {
        let selected: BTreeSet<u32> = selected_color
            .iter()
            .chain(selected_data)
            .copied()
            .collect();
        let mut evicted = 0usize;
        for (index, pool) in self.pools.iter_mut().enumerate() {
            if !selected.contains(&(index as u32)) {
                if let Some(entry) = pool.as_mut() {
                    if entry.deactivate() {
                        evicted += 1;
                        self.view_revision = self.view_revision.wrapping_add(1);
                    } else if entry.in_use != 0 {
                        // This candidate was published as fallback-only.
                        entry.fallback_committed = true;
                    }
                }
            }
        }
        self.evictions_total = self.evictions_total.saturating_add(evicted as u64);
        evicted
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::textures::NativeTextureMip;

    const FORMATS: [NativeTextureFormat; 9] = [
        NativeTextureFormat::Bc1,
        NativeTextureFormat::Bc3,
        NativeTextureFormat::Bc4,
        NativeTextureFormat::Bc5,
        NativeTextureFormat::Bc6hUfloat,
        NativeTextureFormat::Bc6hFloat,
        NativeTextureFormat::Bc7,
        NativeTextureFormat::Rgba8,
        NativeTextureFormat::Rgba16Float,
    ];

    #[test]
    #[ignore = "requires hardware BC support"]
    fn native_all_formats_mip_readback_gpu() {
        let adapter =
            pollster::block_on(wgpu::Instance::default().request_adapter(&Default::default()))
                .unwrap();
        assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features: wgpu::Features::TEXTURE_COMPRESSION_BC,
            ..Default::default()
        }))
        .unwrap();
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("physical mip readback"),
            size: 4 * 8 * 256,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut codes = BTreeSet::new();
        for format in FORMATS {
            let payload = image(format, true);
            let (bw, bh, bytes) = format.block_layout();
            for role in [TextureRole::Color, TextureRole::Data] {
                let key = PoolKey::from_native(role, &payload);
                let code = super::super::texture_descriptor_table::texture_format_code(key.format);
                assert_ne!(code, 0);
                codes.insert(code);
                let pool = PhysicalPool::new(&device, key);
                assert_eq!(pool.upload(&queue, 0, &payload), payload.encoded_bytes());
                let mut encoder = device.create_command_encoder(&Default::default());
                for (i, mip) in payload.mips.iter().enumerate() {
                    encoder.copy_texture_to_buffer(
                        TexelCopyTextureInfo {
                            texture: pool.texture.as_ref().unwrap(),
                            mip_level: i as u32,
                            origin: Origin3d::ZERO,
                            aspect: wgpu::TextureAspect::All,
                        },
                        wgpu::TexelCopyBufferInfo {
                            buffer: &buffer,
                            layout: TexelCopyBufferLayout {
                                offset: i as u64 * 2048,
                                bytes_per_row: Some(256),
                                rows_per_image: None,
                            },
                        },
                        Extent3d {
                            width: mip.width.next_multiple_of(bw),
                            height: mip.height.next_multiple_of(bh),
                            depth_or_array_layers: 1,
                        },
                    );
                }
                queue.submit([encoder.finish()]);
                let slice = buffer.slice(..);
                let (tx, rx) = std::sync::mpsc::channel();
                slice.map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
                device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
                rx.recv().unwrap().unwrap();
                let mapped = slice.get_mapped_range().unwrap();
                for (i, mip) in payload.mips.iter().enumerate() {
                    for (row, expected) in mip
                        .bytes
                        .chunks(mip.width.div_ceil(bw) as usize * bytes)
                        .enumerate()
                    {
                        let start = i * 2048 + row * 256;
                        assert_eq!(
                            &mapped[start..start + expected.len()],
                            expected,
                            "{role:?} {format:?} mip {i}"
                        );
                    }
                }
                drop(mapped);
                buffer.unmap();
            }
        }
        assert_eq!(codes.len(), 13);
    }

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

    /// Residency arbitration must precede allocation and restore exact asset
    /// bytes when a fallback-only candidate acquires a freed native slot.
    #[test]
    #[ignore = "requires hardware GPU with fixed native material slots"]
    fn native_pool_overflow_eviction_promotion_and_pixels_gpu() {
        use super::super::texture_descriptor_table::{
            native_pool_slots, GpuTextureDescriptorTable,
        };

        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .expect("hardware GPU adapter");
        assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_limits: graphon_gfx::desktop_limits(&adapter),
            ..Default::default()
        }))
        .expect("GPU device");

        // A metadata-only candidate must not resurrect stale high-watermark
        // capacity when it is promoted after most of its layers retired.
        let mut virtual_pool = PhysicalPool::new_virtual(PoolKey {
            slices: 1,
            role: TextureRole::Color,
            format: TextureFormat::Rgba8Unorm,
            width: 4,
            height: 4,
            mip_count: 1,
        });
        virtual_pool.capacity = 16;
        virtual_pool.next_layer = 16;
        virtual_pool.in_use = 16;
        for layer in 1..16 {
            virtual_pool.release(layer);
        }
        assert_eq!(virtual_pool.next_layer, 1);
        assert!(!virtual_pool.shrink_to_fit(&device, &queue, false));
        assert_eq!(virtual_pool.capacity, 1);
        assert!(virtual_pool.view.is_none());

        let budget = native_pool_slots(&device);
        eprintln!(
            "texture residency GPU: {:?}, backend={:?}, slots={budget}, sampled_limit={}",
            adapter.get_info().name,
            adapter.get_info().backend,
            device.limits().max_sampled_textures_per_shader_stage
        );
        assert!(budget >= 4, "fixed native material sampling required");
        let mut color = TextureLibrary::with_white_layer();
        let data = TextureLibrary::with_white_layer();
        let mut ids = Vec::new();

        for index in 0..=budget {
            let width = 4u32 << (index % 8);
            let height = 4u32 << (index / 8);
            let pixel = 17 + (index as u8);
            let id = color.push(
                format!("native-residency-overflow-{index}"),
                &[pixel; 4],
                1,
                1,
            );
            color
                .set_native_texture(
                    id,
                    Some(NativeTexturePayload {
                        format: NativeTextureFormat::Rgba8,
                        srgb: false,
                        mips: vec![NativeTextureMip {
                            width,
                            height,
                            bytes: vec![pixel; (width * height * 4) as usize],
                        }],
                    }),
                )
                .unwrap();
            ids.push(id);
        }

        let mut pools = PhysicalTexturePools::default();
        let descriptors = GpuTextureDescriptorTable::new(&device);
        pools.plan(&device, &queue, &color, &data);
        assert_eq!(pools.pool_count(), 0, "planning must not allocate VRAM");
        assert_eq!(pools.reserved_bytes(), 0);
        let (chosen_color, chosen_data) = descriptors.plan_slots(&pools, color.len(), data.len());
        let initial =
            pools.commit_selected(&device, &queue, &color, &data, &chosen_color, &chosen_data);
        assert_eq!(
            initial.promoted_pools, 0,
            "cold allocations are not promotions"
        );
        assert_eq!(initial.uploaded_textures, budget);
        // Fallback data and descriptor publication precede pool retirement.
        pools.retire_unselected(&chosen_color, &chosen_data);
        assert_eq!(pools.pool_count(), budget);
        let overflow = *ids.last().unwrap();
        assert!(pools
            .candidate_location(TextureRole::Color, overflow)
            .is_some());
        assert!(pools.location(TextureRole::Color, overflow).is_none());
        assert_eq!(
            pools
                .commit_selected(&device, &queue, &color, &data, &chosen_color, &chosen_data)
                .uploaded_textures,
            0,
            "stable scene must not upload"
        );

        // Compare engine-owned allocations against the old eager strategy;
        // this is not a driver-wide GPU memory measurement.
        let mut eager = PhysicalTexturePools::default();
        eager.sync(&device, &queue, &color, &data);
        assert_eq!(eager.pool_count(), budget + 1);
        assert!(eager.reserved_bytes() > pools.reserved_bytes());
        drop(eager);

        let removed = ids[0];
        assert!(pools.location(TextureRole::Color, removed).is_some());
        color.set_native_texture(removed, None).unwrap();
        assert!(color.set_native_rgba_enabled(removed, false));
        pools.plan_dirty(&device, &queue, &color, &data, &[removed as usize], &[]);
        let (new_color, new_data) = descriptors.plan_slots(&pools, color.len(), data.len());
        let promotion =
            pools.commit_selected(&device, &queue, &color, &data, &new_color, &new_data);
        pools.retire_unselected(&new_color, &new_data);
        assert_eq!(promotion.promoted_pools, 1);
        assert_eq!(promotion.uploaded_textures, 1);
        assert_eq!(pools.pool_count(), budget);
        let loc = pools
            .location(TextureRole::Color, overflow)
            .expect("promoted asset must be addressable");

        // Hardware texture readback validates real uploaded pixels, not
        // merely the metadata in the logical descriptor table.
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("promoted native texel readback"),
            size: 256,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("promoted native pool pixel validation"),
        });
        encoder.copy_texture_to_buffer(
            TexelCopyTextureInfo {
                texture: pools.pools[loc.pool as usize]
                    .as_ref()
                    .unwrap()
                    .texture
                    .as_ref()
                    .unwrap(),
                mip_level: 0,
                origin: Origin3d {
                    x: 0,
                    y: 0,
                    z: loc.layer,
                },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(256),
                    rows_per_image: Some(1),
                },
            },
            Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([encoder.finish()]);
        let slice = readback.slice(..);
        let (sender, receiver) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            sender.send(result).unwrap()
        });
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        receiver.recv().unwrap().unwrap();
        let bytes = slice.get_mapped_range().expect("mapped readback range");
        let expected = 17 + budget as u8;
        assert_eq!(&bytes[..4], &[expected; 4]);
        drop(bytes);
        readback.unmap();

        pools.plan(&device, &queue, &color, &data);
        assert_eq!(
            pools
                .commit_selected(&device, &queue, &color, &data, &new_color, &new_data)
                .uploaded_textures,
            0,
            "unchanged frames cannot cause redundant native uploads"
        );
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
        for fmt in FORMATS {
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
    #[ignore = "hardware array pool growth, layer addressing and R16 readback"]
    fn material_array_slice_pool_growth_preserves_disjoint_asset_ranges() {
        let adapter =
            pollster::block_on(wgpu::Instance::default().request_adapter(&Default::default()))
                .unwrap();
        assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features: wgpu::Features::TEXTURE_FORMAT_16BIT_NORM,
            required_limits: graphon_gfx::desktop_limits(&adapter),
            ..Default::default()
        }))
        .unwrap();
        let mut pools = PhysicalTexturePools::default();
        let mut lib = TextureLibrary::with_white_layer();
        let data = TextureLibrary::with_white_layer();
        let mut ids = Vec::new();
        for asset in 0..2u16 {
            let mut s = crate::scalar_texture::ScalarTexture::from_ktx2(include_bytes!(
                "../../../../assets/textures/blue_noise_stbn.ktx2"
            ))
            .unwrap();
            assert_eq!(s.layers, 8);
            for (m, level) in s.levels.iter_mut().enumerate() {
                let plane = ((s.width >> m).max(1) * (s.height >> m).max(1)) as usize;
                for (i, p) in level.chunks_exact_mut(2).enumerate() {
                    let v = asset * 256 + (i / plane) as u16;
                    p.copy_from_slice(&v.to_le_bytes());
                }
            }
            let id = lib.push_asset(TextureAsset::from_scalar(format!("array-{asset}"), s));
            pools.sync(&device, &queue, &lib, &data);
            ids.push(pools.location(TextureRole::Color, id).unwrap());
        }
        let (first, second) = (ids[0], ids[1]);
        assert_eq!(first.pool, second.pool);
        assert_eq!((first.layer, second.layer), (0, 8));
        let pool = pools.pools[first.pool as usize].as_ref().unwrap();
        let gpu = pool.texture.as_ref().unwrap();
        assert_eq!(gpu.depth_or_array_layers(), 16);
        let read = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 16 * 256,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(
            gpu.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &read,
                layout: TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(256),
                    rows_per_image: Some(1),
                },
            },
            Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 16,
            },
        );
        queue.submit([enc.finish()]);
        let sl = read.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        sl.map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        let bytes = sl.get_mapped_range().unwrap();
        for plane in 0..16usize {
            let o = 256 * plane;
            assert_eq!(
                u16::from_le_bytes([bytes[o], bytes[o + 1]]),
                ((plane / 8) * 256 + plane % 8) as u16,
                "plane {plane}"
            );
        }
        drop(bytes);
        read.unmap();
    }

    #[test]
    #[ignore = "real hardware with intentionally disabled R16Unorm and limited bindings"]
    fn material_array_slice_limited_tier_never_uploads_preview() {
        let adapter =
            pollster::block_on(wgpu::Instance::default().request_adapter(&Default::default()))
                .unwrap();
        assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        assert!(!device
            .features()
            .contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM));
        let scalar = crate::scalar_texture::ScalarTexture::from_ktx2(include_bytes!(
            "../../../../assets/textures/blue_noise_stbn.ktx2"
        ))
        .unwrap();
        let mut color = TextureLibrary::with_white_layer();
        let id = color.push_asset(TextureAsset::from_scalar("limited-scalar".into(), scalar));
        let data = TextureLibrary::with_white_layer();
        let mut pools = PhysicalTexturePools::default();
        pools.sync(&device, &queue, &color, &data);
        assert!(pools.location(TextureRole::Color, id).is_none());
        let mut indexed = IndexedPool::new(TextureRole::Color);
        indexed.resize(&device, color.len());
        assert!(indexed.upload(&queue, &color, id as usize, id) > 0);
        assert!(
            !color.asset(id as usize).has_cpu_pixels(),
            "indexed fallback decoded a lossy preview"
        );
        assert_eq!(
            indexed.owner(id),
            Some((id as usize, color.generation(id as usize)))
        );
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
            let texture = pools.pools[location.pool as usize]
                .as_ref()
                .unwrap()
                .texture
                .as_ref()
                .unwrap();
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
        let current = (
            TextureRole::Color,
            color_id,
            color.generation(color_id as usize),
        );
        assert!(pools
            .sampled_layers_view(&[current], TextureViewDimension::D2)
            .is_none());
        let updated = pools.sync_dirty(&device, &queue, &color, &data, &[color_id as usize], &[]);
        assert!(pools
            .sampled_layers_view(&[current], TextureViewDimension::D2)
            .is_some());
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
        let second_id = color.push("second".into(), &[255; 4], 1, 1);
        pools.sync(&device, &queue, &color, &data);
        let pair =
            [color_id, second_id].map(|i| (TextureRole::Color, i, color.generation(i as usize)));
        assert!(pools
            .sampled_layers_view(&pair, TextureViewDimension::D2Array)
            .is_some());
        assert!(pools
            .sampled_layers_view(&pair, TextureViewDimension::D2)
            .is_none());
        assert!(pools
            .sampled_layers_view(&[pair[1], pair[0]], TextureViewDimension::D2Array)
            .is_none());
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
        // Direct Post/Sky D2 sampling and native material D2Array sampling
        // must read IDENTICAL compressed texels from the SAME GPU texture.
        // No compatibility RGBA texture or CPU decoding is involved.
        let slice_view = pools
            .sampled_layer_view(TextureRole::Color, id, TextureViewDimension::D2)
            .expect("resident BC1 texture exposes a native 2D layer view");
        assert!(pools
            .sampled_layer_view(TextureRole::Color, id, TextureViewDimension::D2Array)
            .is_some());
        assert!(pools
            .sampled_layer_view(TextureRole::Color, id, TextureViewDimension::D3)
            .is_none());
        let pool_view = pools.view(first.pool).unwrap();
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("native physical layer sampler test layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("native physical layer sampler test pipeline layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("native physical layer sampler test WGSL"),
            source: wgpu::ShaderSource::Wgsl(std::borrow::Cow::Borrowed(
                r#"
@group(0) @binding(0) var physical_slice: texture_2d<f32>;
@group(0) @binding(1) var physical_array: texture_2d_array<f32>;
@group(0) @binding(2) var linear_sampler: sampler;
@group(0) @binding(3) var<storage, read_write> sampled: array<vec4f>;
@compute @workgroup_size(1)
fn main() {
    sampled[0] = textureSampleLevel(physical_slice, linear_sampler, vec2f(0.5), 0.0);
    sampled[1] = textureSampleLevel(physical_array, linear_sampler, vec2f(0.5), 0, 0.0);
}
"#,
            )),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("native physical layer sampler test"),
            layout: Some(&pipeline_layout),
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let output = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("native physical samples"),
            size: 32,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("native physical samples staging"),
            size: 32,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("native physical layer sampler test group"),
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&slice_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(pool_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: output.as_entire_binding(),
                },
            ],
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("native physical layer sampler test encoder"),
        });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("native physical layer sampler test pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&output, 0, &readback, 0, 32);
        queue.submit([encoder.finish()]);
        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| tx.send(result).unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        let mapped_samples = slice.get_mapped_range().unwrap();
        // image(Bc1) fills every compressed block with 0x55: its RGB565
        // endpoints are both 0x5555 and every texel selects endpoint 1.
        // A BC1 sRGB view must decode these RGB565 colors to linear light.
        let srgb_to_linear = |v: f32| {
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        let expected = [
            srgb_to_linear(10.0 / 31.0),
            srgb_to_linear(42.0 / 63.0),
            srgb_to_linear(21.0 / 31.0),
            1.0,
        ];
        for (channel, &expected_value) in expected.iter().enumerate() {
            let offset = channel * 4;
            let a = f32::from_le_bytes(mapped_samples[offset..offset + 4].try_into().unwrap());
            let b =
                f32::from_le_bytes(mapped_samples[offset + 16..offset + 20].try_into().unwrap());
            assert!(a.is_finite() && b.is_finite());
            assert!(
                (a - b).abs() <= 1e-6,
                "native D2/array BC sample mismatch at {channel}: {a} vs {b}"
            );
            assert!(
                (a - expected_value).abs() <= 0.005,
                "BC1 sRGB channel {channel}: sampled {a}, expected {expected_value}"
            );
        }
        drop(mapped_samples);
        readback.unmap();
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
