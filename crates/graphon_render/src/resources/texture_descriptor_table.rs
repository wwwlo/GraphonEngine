//! GPU descriptor table: logical texture ID -> native pool view slot/layer/format.
//! The global bindless table is optional. Fixed native pool bindings in the
//! material/frame layouts also work without texture binding-array features.
//! Each table begins with a header record containing the live logical count.
//! Record (logical_id + 1) has four u32 fields:
//!   slot_plus_one (0 => fallback), physical_base_layer, packed source shape/count/format, mip_count.

use super::physical_texture_pools::{IndexedPool, PhysicalTexturePools, TextureRole};
use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroU32,
};
use wgpu::{
    BindGroup, BindGroupDescriptor, BindGroupEntry, BindGroupLayout, BindGroupLayoutDescriptor,
    BindGroupLayoutEntry, BindingResource, BindingType, Buffer, BufferBindingType,
    BufferDescriptor, BufferUsages, Device, Queue, ShaderStages, Texture, TextureDescriptor,
    TextureDimension, TextureFormat, TextureSampleType, TextureUsages, TextureView,
    TextureViewDescriptor, TextureViewDimension,
};

pub const DESC_BYTES: u64 = 16;
const GENERATION_BYTES: u64 = 8;
const ARRAY_SHAPE_BIT: u32 = 1 << 30;
const EXTRA_SLICE_MASK: u32 = 0x3fff_ff00;

/// Reserve the existing 32 sampled textures and account for both Frame and
/// Post/Sky in a single pipeline. Shadow has the highest starting binding.
fn fixed_slots(limits: &wgpu::Limits) -> usize {
    let sampled = limits.max_sampled_textures_per_shader_stage;
    if sampled < 48 {
        return 0;
    }
    ((sampled - 32) / 4).min(limits.max_bindings_per_bind_group.saturating_sub(20) / 2) as usize
}

pub fn native_pool_slots(device: &Device) -> usize {
    // Bindless and fixed consumers must address the same resident set.
    // On limited devices both share only the indexed pool at slot zero.
    fixed_slots(&device.limits())
}

pub fn supports_native_material_sampling(device: &Device) -> bool {
    fixed_slots(&device.limits()) > 0
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct GpuTextureDescriptor {
    pub slot_plus_one: u32,
    pub layer: u32,
    pub format: u32,
    pub mips: u32,
}
impl GpuTextureDescriptor {
    /// High bit marks a material composed from two native single-layer images.
    /// Low byte is still the primary format; bits 8..30 address the companion
    /// logical record in this table (not an adjacent layer or a fixed slot).
    pub fn grass_binding(self) -> Option<(crate::textures::GrassMode, u32)> {
        use crate::textures::GrassMode;
        if self.format & 0x8000_0000 == 0 {
            return None;
        }
        let mode = match self.format_code() {
            5 => GrassMode::Ga12,
            13 => GrassMode::Ga24,
            _ => return None,
        };
        Some((mode, (self.format & 0x7fff_ff00) >> 8))
    }

    fn set_grass_binding(&mut self, mode: crate::textures::GrassMode, id: u32) -> bool {
        use crate::textures::GrassMode;
        if id >= (1 << 23)
            || !matches!(
                (mode, self.format_code()),
                (GrassMode::Ga12, 5) | (GrassMode::Ga24, 13)
            )
        {
            return false;
        }
        self.format = 0x8000_0000 | (id << 8) | self.format_code();
        true
    }

    /// Native format enumeration, independent of the number of array slices.
    pub fn format_code(self) -> u32 {
        self.format & 0xff
    }

    /// Bit 31 identifies compound grass (whose companion ID may use bit 30).
    pub fn is_2d_array(self) -> bool {
        self.format & 0xc000_0000 == ARRAY_SHAPE_BIT
    }

    /// Number of valid planes starting at `layer` in the bound native pool.
    pub fn slice_count(self) -> u32 {
        if self.grass_binding().is_some() {
            1
        } else {
            ((self.format & EXTRA_SLICE_MASK) >> 8) + 1
        }
    }

    pub fn to_bytes(self) -> [u8; 16] {
        let mut bytes = [0; 16];
        for (i, value) in [self.slot_plus_one, self.layer, self.format, self.mips]
            .into_iter()
            .enumerate()
        {
            bytes[i * 4..i * 4 + 4].copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }
}
pub fn texture_format_code(format: TextureFormat) -> u32 {
    match format {
        TextureFormat::Rgba8Unorm => 1,
        TextureFormat::Rgba8UnormSrgb => 2,
        TextureFormat::Rgba16Float => 3,
        TextureFormat::Bc1RgbaUnorm => 4,
        TextureFormat::Bc1RgbaUnormSrgb => 5,
        TextureFormat::Bc3RgbaUnorm => 6,
        TextureFormat::Bc3RgbaUnormSrgb => 7,
        TextureFormat::Bc4RUnorm => 8,
        TextureFormat::Bc5RgUnorm => 9,
        TextureFormat::Bc6hRgbUfloat => 10,
        TextureFormat::Bc6hRgbFloat => 11,
        TextureFormat::Bc7RgbaUnorm => 12,
        TextureFormat::Bc7RgbaUnormSrgb => 13,
        TextureFormat::R8Unorm => 14,
        TextureFormat::R16Unorm => 15,
        _ => 0,
    }
}

/// Native binding array usage requires both texture arrays and nonuniform
/// indexing. Other adapters use fixed physical pool slots.
pub fn supports_native_descriptors(device: &Device) -> bool {
    device.features().contains(
        wgpu::Features::TEXTURE_BINDING_ARRAY
            | wgpu::Features::SAMPLED_TEXTURE_AND_STORAGE_BUFFER_ARRAY_NON_UNIFORM_INDEXING,
    ) && device.limits().max_binding_array_elements_per_shader_stage
        >= (2 * (native_pool_slots(device) + 1)) as u32
        && device.limits().max_sampled_textures_per_shader_stage >= 10
}

/// Two storage tables followed by the views of their respective roles.
pub(crate) fn native_material_layout_entries(
    device: &Device,
    base: u32,
) -> Vec<BindGroupLayoutEntry> {
    let base = base + 2;
    let slots = native_pool_slots(device);
    let storage = |binding| BindGroupLayoutEntry {
        binding,
        visibility: ShaderStages::VERTEX_FRAGMENT,
        ty: BindingType::Buffer {
            ty: BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    };
    let textures = |binding| BindGroupLayoutEntry {
        binding,
        visibility: ShaderStages::VERTEX_FRAGMENT,
        ty: BindingType::Texture {
            sample_type: TextureSampleType::Float { filterable: true },
            view_dimension: TextureViewDimension::D2Array,
            multisampled: false,
        },
        count: None,
    };
    let mut entries = Vec::with_capacity(2 + slots * 2);
    entries.push(storage(base));
    entries.extend((0..slots).map(|i| textures(base + 1 + i as u32)));
    entries.push(storage(base + 1 + slots as u32));
    entries.extend((0..slots).map(|i| textures(base + 2 + slots as u32 + i as u32)));
    entries
}

/// Unoccupied native view binding. A sentinel, rather than a shorter slot
/// array, keeps the physical slot of every surviving pool stable after
/// retirement or reimport; the binding resolves to the dummy TextureView.
const VACANT_NATIVE_POOL: u32 = u32::MAX;

/// Pick the pools covering the largest number of *logical* material textures.
/// A pool with many assets displaces a less-used pool even if that pool was
/// bound previously. Ties prefer existing slots to avoid shader descriptor
/// churn; pool ID is the final deterministic tie-breaker.
///
/// Preserve the slot index of every survivor and fill only the vacancies.
/// Changing [A,B,C,D] to [A,E,C,D] touches only B's view and the descriptors
/// of textures which genuinely changed native/fallback membership.
fn rank_native_pool_slots(
    slots: usize,
    coverage: &BTreeMap<u32, usize>,
    previous: &[u32],
) -> Vec<u32> {
    let mut ranked: Vec<(u32, usize)> = coverage.iter().map(|(&id, &count)| (id, count)).collect();
    ranked.sort_by(|(a_id, a_count), (b_id, b_count)| {
        b_count
            .cmp(a_count)
            .then_with(|| previous.contains(b_id).cmp(&previous.contains(a_id)))
            .then_with(|| a_id.cmp(b_id))
    });
    let mut chosen: BTreeSet<u32> = ranked.iter().take(slots).map(|&(id, _)| id).collect();
    let mut selected = vec![VACANT_NATIVE_POOL; slots];
    for (slot, &id) in previous.iter().take(slots).enumerate() {
        if chosen.remove(&id) {
            selected[slot] = id;
        }
    }
    for (id, _) in ranked {
        if chosen.remove(&id) {
            let empty = selected
                .iter_mut()
                .find(|slot| **slot == VACANT_NATIVE_POOL)
                .expect("native pool slot must have a vacancy");
            *empty = id;
        }
    }
    selected
}

/// Persist physical pool membership separately from shader descriptors:
/// fallback descriptor records do not encode an unbound physical pool ID.
/// The cache allows hot reimports to update pool popularity in O(dirty IDs)
/// without walking every logical texture on every asset edit.
fn collect_pool_membership(
    pools: &PhysicalTexturePools,
    role: TextureRole,
    count: usize,
) -> (Vec<Option<u32>>, BTreeMap<u32, usize>) {
    let membership: Vec<_> = (0..count)
        .map(|index| {
            pools
                .candidate_location(role, index as u32)
                .map(|loc| loc.pool)
        })
        .collect();
    let mut coverage = BTreeMap::new();
    for &pool in membership.iter().flatten() {
        *coverage.entry(pool).or_insert(0) += 1;
    }
    (membership, coverage)
}

/// Build the changed slice of a cached membership map without mutating it.
/// Repeated dirty IDs count only once; a view replacement triggers full sync
/// independently, so this path only handles unchanged pool resources.
fn update_pool_coverage(
    pools: &PhysicalTexturePools,
    role: TextureRole,
    ids: &[usize],
    membership: &[Option<u32>],
    coverage: &mut BTreeMap<u32, usize>,
) -> Vec<(usize, Option<u32>)> {
    let mut seen = BTreeSet::new();
    let mut changed = Vec::new();
    for &id in ids {
        if id >= membership.len() || !seen.insert(id) {
            continue;
        }
        let old = membership[id];
        let new = pools
            .candidate_location(role, id as u32)
            .map(|loc| loc.pool);
        if old == new {
            continue;
        }
        if let Some(old) = old {
            let count = coverage.get_mut(&old).expect("cached pool coverage");
            *count -= 1;
            if *count == 0 {
                coverage.remove(&old);
            }
        }
        if let Some(new) = new {
            *coverage.entry(new).or_insert(0) += 1;
        }
        changed.push((id, new));
    }
    changed
}

fn record_for(
    pools: &PhysicalTexturePools,
    role: TextureRole,
    index: usize,
    slots: &[u32],
) -> GpuTextureDescriptor {
    let grass = pools.grass_pair(role, index);
    let source_array = pools.native_scalar_array_shape(role, index);
    let unavailable = GpuTextureDescriptor {
        format: 255,
        ..Default::default()
    };
    if let Some(loc) = pools.location(role, index as u32) {
        if let Some(slot) = slots.iter().position(|v| *v == loc.pool) {
            let mut record = GpuTextureDescriptor {
                slot_plus_one: slot as u32 + 1,
                layer: loc.layer,
                // Shape is authored, not inferred from pool width: layerCount=1 is still D2Array.
                format: texture_format_code(loc.format)
                    | ((pools.slices_per_asset(loc.pool) - 1) << 8)
                    | if source_array == Some(true) {
                        ARRAY_SHAPE_BIT
                    } else {
                        0
                    },
                mips: loc.mip_count,
            };
            if let Some((mode, companion)) = grass {
                let Some((id, generation)) = companion else {
                    return unavailable;
                };
                let Some(other) = pools.location(role, id) else {
                    return unavailable;
                };
                let expected = match mode {
                    crate::textures::GrassMode::Ga12 => TextureFormat::Bc5RgUnorm,
                    crate::textures::GrassMode::Ga24 => TextureFormat::R16Unorm,
                };
                if generation == 0
                    || pools.resident_generation(role, id) != Some(generation)
                    || other.format != expected
                    || (other.width, other.height, other.mip_count)
                        != (loc.width, loc.height, loc.mip_count)
                    || !slots.contains(&other.pool)
                    || pools.slices_per_asset(other.pool) != 1
                    || !record.set_grass_binding(mode, id)
                {
                    return unavailable;
                }
            }
            return record;
        }
    }
    if grass.is_some() || source_array.is_some() {
        // Missing native data must not masquerade as an ordinary indexed RGBA image.
        return unavailable;
    }
    GpuTextureDescriptor {
        layer: index as u32,
        slot_plus_one: 0,
        format: texture_format_code(if role == TextureRole::Color {
            TextureFormat::Rgba8UnormSrgb
        } else {
            TextureFormat::Rgba8Unorm
        }),
        mips: crate::textures::TEXTURE_MIP_LEVELS,
    }
}

fn create_records(
    pools: &PhysicalTexturePools,
    role: TextureRole,
    count: usize,
    slots: &[u32],
) -> Vec<GpuTextureDescriptor> {
    let mut desc = Vec::with_capacity(count + 1);
    desc.push(GpuTextureDescriptor {
        slot_plus_one: count.try_into().unwrap_or(u32::MAX),
        ..Default::default()
    });
    desc.extend((0..count).map(|id| record_for(pools, role, id, slots)));
    desc
}

/// The physical RGBA fallback occupies only the layers that cannot be sampled
/// from a native pool. Scene logical IDs remain unchanged in the GPU table.
fn compact_fallback_records(records: &mut [GpuTextureDescriptor]) -> u32 {
    let mut next_layer = 0u32;
    for record in records.iter_mut().skip(1) {
        if record.slot_plus_one == 0 {
            record.layer = next_layer;
            next_layer += 1;
        }
    }
    next_layer
}

fn make_buffer(device: &Device, name: &'static str, capacity: usize) -> Buffer {
    graphon_gfx::create_buffer_with_sharing(
        device,
        &BufferDescriptor {
            label: Some(name),
            // Keep the existing 16-byte address ABI. The tail packs two u64
            // generations per descriptor-sized word, indexed by logical ID.
            size: capacity.max(2) as u64 * (DESC_BYTES + GENERATION_BYTES),
            usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        },
        graphon_gfx::device_has_async_compute(device),
    )
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DescriptorSyncStats {
    pub buffer_writes: u32,
    pub generation_writes: u32,
    pub generation_bytes: u64,
    pub remapped: bool,
    pub resized: bool,
    pub uploaded_bytes: u64,
    pub bind_group_rebuilt: bool,
    pub native_count: usize,
    pub fallback_count: usize,
}

fn write_generations(
    queue: &Queue,
    buffer: &Buffer,
    capacity: usize,
    first: usize,
    generations: &[u64],
    stats: &mut DescriptorSyncStats,
) {
    let offset = capacity as u64 * DESC_BYTES + first as u64 * GENERATION_BYTES;
    let bytes = bytemuck::cast_slice(generations);
    queue.write_buffer(buffer, offset, bytes);
    stats.generation_writes += 1;
    stats.generation_bytes += bytes.len() as u64;
}

fn update_records(
    device: &Device,
    queue: &Queue,
    buffer: &mut Buffer,
    capacity: &mut usize,
    previous: &mut Vec<GpuTextureDescriptor>,
    mut next: Vec<GpuTextureDescriptor>,
    generations: &mut Vec<u64>,
    pools: &PhysicalTexturePools,
    role: TextureRole,
    label: &'static str,
    stats: &mut DescriptorSyncStats,
) {
    if next.len() > *capacity {
        *capacity = next.len().next_power_of_two();
        *buffer = make_buffer(device, label, *capacity);
        previous.clear();
        generations.clear();
        stats.bind_group_rebuilt = true;
    }
    next[0].layer = *capacity as u32;
    let current: Vec<_> = (0..next.len() - 1)
        .map(|id| pools.logical_generation(role, id))
        .collect();
    if current != *generations {
        if !current.is_empty() {
            write_generations(queue, buffer, *capacity, 0, &current, stats);
        }
        *generations = current;
    }
    let size = next.len().max(previous.len());
    let mut first = None;
    for index in 0..=size {
        let value = next.get(index).copied().unwrap_or_default();
        let dirty = index < size
            && ((index >= previous.len() && index < next.len())
                || (index < previous.len() && previous[index] != value));
        if dirty && first.is_none() {
            first = Some(index);
        }
        if (!dirty || index == size) && first.is_some() {
            let from = first.take().unwrap();
            let mut bytes = Vec::with_capacity((index - from) * DESC_BYTES as usize);
            for item in from..index {
                bytes.extend_from_slice(&next.get(item).copied().unwrap_or_default().to_bytes());
            }
            queue.write_buffer(buffer, from as u64 * DESC_BYTES, &bytes);
            stats.buffer_writes += 1;
            stats.uploaded_bytes += bytes.len() as u64;
        }
    }
    *previous = next;
}

fn views_for_slots<'a>(
    pools: &'a PhysicalTexturePools,
    slots: &[u32],
    dummy: &'a TextureView,
) -> Vec<&'a TextureView> {
    slots
        .iter()
        .map(|id| pools.view(*id).unwrap_or(dummy))
        .collect()
}

/// The fixed and bindless layouts share slot order and GPU records.
pub struct GpuTextureDescriptorTable {
    enabled: bool,
    material_enabled: bool,
    color_generations: Vec<u64>,
    data_generations: Vec<u64>,
    color_entries: Vec<GpuTextureDescriptor>,
    data_entries: Vec<GpuTextureDescriptor>,
    color_buffer: Buffer,
    data_buffer: Buffer,
    color_capacity: usize,
    data_capacity: usize,
    color_slots: Vec<u32>,
    data_slots: Vec<u32>,
    color_membership: Vec<Option<u32>>,
    data_membership: Vec<Option<u32>>,
    color_coverage: BTreeMap<u32, usize>,
    data_coverage: BTreeMap<u32, usize>,
    /// Stable clones of the views used by material frame and shadow groups.
    bound_color_views: Vec<TextureView>,
    bound_data_views: Vec<TextureView>,
    last_view_revision: u64,
    active_native_count: usize,
    active_fallback_count: usize,
    color_fallback_count: usize,
    data_fallback_count: usize,
    layout: Option<BindGroupLayout>,
    group: Option<BindGroup>,
    dummy_texture: Option<Texture>,
    dummy_initialized: bool,
    dummy_view: Option<TextureView>,
    indexed: [IndexedPool; 2],
}
impl GpuTextureDescriptorTable {
    pub fn new(device: &Device) -> Self {
        let slots = native_pool_slots(device);
        let enabled = supports_native_descriptors(device);
        let material_enabled = supports_native_material_sampling(device);
        let (layout, texture, view) = {
            let storage = |binding| BindGroupLayoutEntry {
                binding,
                visibility: ShaderStages::VERTEX_FRAGMENT | ShaderStages::COMPUTE,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            };
            let sampled = |binding, num: u32| BindGroupLayoutEntry {
                binding,
                visibility: ShaderStages::VERTEX_FRAGMENT | ShaderStages::COMPUTE,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: true },
                    view_dimension: TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: NonZeroU32::new(num),
            };
            let layout = enabled.then(|| {
                device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                    label: Some("GPU material descriptor table layout"),
                    entries: &[
                        storage(0),
                        sampled(1, slots as u32 + 1),
                        storage(2),
                        sampled(3, slots as u32 + 1),
                        BindGroupLayoutEntry {
                            binding: 6,
                            visibility: ShaderStages::VERTEX_FRAGMENT | ShaderStages::COMPUTE,
                            ty: BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                            count: None,
                        },
                    ],
                })
            });
            let texture = graphon_gfx::create_texture_with_sharing(device, &TextureDescriptor {
                label: Some("GPU descriptor vacant native slot"),
                size: wgpu::Extent3d {
                    width: 4,
                    height: 4,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::Rgba8Unorm,
                // COPY_DST also prevents the backend from picking an implicit
                // graphics-only render-pass clear for this sampled resource.
                usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
                view_formats: &[],
            }, graphon_gfx::device_has_async_compute(device));
            let view = texture.create_view(&TextureViewDescriptor {
                dimension: Some(TextureViewDimension::D2Array),
                ..Default::default()
            });
            (layout, Some(texture), Some(view))
        };
        Self {
            enabled,
            material_enabled,
            color_entries: Vec::new(),
            data_entries: Vec::new(),
            color_generations: Vec::new(),
            data_generations: Vec::new(),
            color_buffer: make_buffer(device, "GPU color descriptors", 4),
            data_buffer: make_buffer(device, "GPU data descriptors", 4),
            color_capacity: 4,
            data_capacity: 4,
            color_slots: Vec::new(),
            data_slots: Vec::new(),
            color_membership: Vec::new(),
            data_membership: Vec::new(),
            color_coverage: BTreeMap::new(),
            data_coverage: BTreeMap::new(),
            bound_color_views: view
                .as_ref()
                .map(|v| vec![v.clone(); slots])
                .unwrap_or_default(),
            bound_data_views: view
                .as_ref()
                .map(|v| vec![v.clone(); slots])
                .unwrap_or_default(),
            last_view_revision: 0,
            active_native_count: 0,
            active_fallback_count: 0,
            color_fallback_count: 0,
            data_fallback_count: 0,
            layout,
            group: None,
            dummy_texture: texture,
            dummy_initialized: false,
            dummy_view: view,
            indexed: [
                IndexedPool::new(TextureRole::Color),
                IndexedPool::new(TextureRole::Data),
            ],
        }
    }

    /// Vacant slots also participate in compute bind groups even when no
    /// material textures exist. Publish the exact WebGPU zero-initialized
    /// value on the graphics queue before any consumers (including C0).
    /// The immutable placeholder has allocation lifetime, not RT generation.
    pub(crate) fn initialize_vacant_slot(&mut self, queue: &Queue) {
        if self.dummy_initialized {
            return;
        }
        if let Some(texture) = &self.dummy_texture {
            queue.write_texture(
                texture.as_image_copy(),
                &[0; 4 * 4 * 4],
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4 * 4),
                    rows_per_image: Some(4),
                },
                texture.size(),
            );
        }
        self.dummy_initialized = true;
    }
    pub(super) fn indexed_pool(&self, role: TextureRole) -> &IndexedPool {
        &self.indexed[role as usize]
    }
    pub(crate) fn pool_view(&self, role: TextureRole) -> &TextureView {
        self.indexed_pool(role)
            .view()
            .or(self.dummy_view.as_ref())
            .expect("vacant physical slot")
    }
    pub(super) fn upload_indexed(
        &mut self,
        queue: &Queue,
        role: TextureRole,
        library: &crate::textures::TextureLibrary,
        dirty: Option<&[usize]>,
    ) -> (usize, u64) {
        let mut count = 0;
        let mut bytes = 0;
        let mut upload = |id: usize| {
            if id >= library.len() {
                return;
            }
            let Some(record) = self.descriptor(role, id as u32) else {
                return;
            };
            if record.slot_plus_one != 0 {
                return;
            }
            let written = self.indexed[role as usize].upload(queue, library, id, record.layer);
            count += usize::from(written != 0);
            bytes += written;
        };
        if let Some(ids) = dirty {
            ids.iter().copied().for_each(upload);
        } else {
            (0..library.len()).for_each(upload);
        }
        (count, bytes)
    }

    pub fn native_enabled(&self) -> bool {
        self.enabled
    }

    pub fn material_enabled(&self) -> bool {
        self.material_enabled
    }
    pub fn layout(&self) -> Option<&BindGroupLayout> {
        self.layout.as_ref()
    }
    pub fn bind_group(&self) -> Option<&BindGroup> {
        self.group.as_ref()
    }
    /// Individually bound native pools for frame/shadow groups. wgpu 30
    /// prohibits binding arrays in the same group as uniform buffers, so
    /// production pipelines use fixed view slots selected through WGSL.
    pub(crate) fn material_bindings(&self, base: u32) -> Vec<BindGroupEntry<'_>> {
        let base = base + 2;
        let slots = self.bound_color_views.len();
        let mut entries = Vec::with_capacity(2 + slots * 2);
        entries.push(BindGroupEntry {
            binding: base,
            resource: self.color_buffer.as_entire_binding(),
        });
        entries.extend(
            self.bound_color_views
                .iter()
                .enumerate()
                .map(|(i, view)| BindGroupEntry {
                    binding: base + 1 + i as u32,
                    resource: BindingResource::TextureView(view),
                }),
        );
        entries.push(BindGroupEntry {
            binding: base + 1 + slots as u32,
            resource: self.data_buffer.as_entire_binding(),
        });
        entries.extend(
            self.bound_data_views
                .iter()
                .enumerate()
                .map(|(i, view)| BindGroupEntry {
                    binding: base + 2 + slots as u32 + i as u32,
                    resource: BindingResource::TextureView(view),
                }),
        );
        entries
    }

    pub fn color_buffer(&self) -> &Buffer {
        &self.color_buffer
    }
    pub fn data_buffer(&self) -> &Buffer {
        &self.data_buffer
    }
    pub fn descriptor(&self, role: TextureRole, id: u32) -> Option<GpuTextureDescriptor> {
        match role {
            TextureRole::Color => self.color_entries.get(id as usize + 1).copied(),
            TextureRole::Data => self.data_entries.get(id as usize + 1).copied(),
        }
    }
    pub fn counts(&self) -> (usize, usize) {
        (
            self.color_entries.len().saturating_sub(1),
            self.data_entries.len().saturating_sub(1),
        )
    }

    pub fn fallback_layer_count(&self, role: TextureRole) -> usize {
        match role {
            TextureRole::Color => self.color_fallback_count,
            TextureRole::Data => self.data_fallback_count,
        }
    }

    /// Diagnostic-only check of live descriptor-slot addressability.
    pub fn has_selected_pool(&self, pool_id: u32) -> bool {
        self.color_slots.contains(&pool_id) || self.data_slots.contains(&pool_id)
    }
    /// Select stable native slots from metadata-only candidate membership.
    /// Must run before GPU allocation; uses the same arbitration rules as sync.
    pub fn plan_slots(
        &self,
        pools: &PhysicalTexturePools,
        colors_count: usize,
        data_count: usize,
    ) -> (Vec<u32>, Vec<u32>) {
        if !(self.enabled || self.material_enabled) {
            return (Vec::new(), Vec::new());
        }
        let (_, colors) = collect_pool_membership(pools, TextureRole::Color, colors_count);
        let (_, data) = collect_pool_membership(pools, TextureRole::Data, data_count);
        (
            rank_native_pool_slots(self.bound_color_views.len(), &colors, &self.color_slots),
            rank_native_pool_slots(self.bound_data_views.len(), &data, &self.data_slots),
        )
    }

    /// Fast arbitration for hot reimports: update the cached coverage only
    /// for unique dirty logical IDs, then rank physical pools. Avoid scanning
    /// the entire texture library whenever a single asset changes.
    pub fn plan_slots_dirty(
        &self,
        pools: &PhysicalTexturePools,
        colors_count: usize,
        data_count: usize,
        color_ids: &[usize],
        data_ids: &[usize],
    ) -> (Vec<u32>, Vec<u32>) {
        if !(self.enabled || self.material_enabled) {
            return (Vec::new(), Vec::new());
        }
        if self.color_membership.len() != colors_count || self.data_membership.len() != data_count {
            return self.plan_slots(pools, colors_count, data_count);
        }
        let mut color_coverage = self.color_coverage.clone();
        let mut data_coverage = self.data_coverage.clone();
        update_pool_coverage(
            pools,
            TextureRole::Color,
            color_ids,
            &self.color_membership,
            &mut color_coverage,
        );
        update_pool_coverage(
            pools,
            TextureRole::Data,
            data_ids,
            &self.data_membership,
            &mut data_coverage,
        );
        (
            rank_native_pool_slots(
                self.bound_color_views.len(),
                &color_coverage,
                &self.color_slots,
            ),
            rank_native_pool_slots(
                self.bound_data_views.len(),
                &data_coverage,
                &self.data_slots,
            ),
        )
    }

    /// The retirement following fallback upload removes only unbound views.
    pub fn acknowledge_unselected_retirement(&mut self, pools: &PhysicalTexturePools) {
        self.last_view_revision = pools.view_revision();
    }

    /// Called only on full library revisions or dirty texture updates.
    pub fn sync(
        &mut self,
        device: &Device,
        queue: &Queue,
        pools: &PhysicalTexturePools,
        colors_count: usize,
        data_count: usize,
        sampler: &wgpu::Sampler,
    ) -> DescriptorSyncStats {
        self.initialize_vacant_slot(queue);
        let mut stats = DescriptorSyncStats::default();
        let (color_membership, color_coverage) =
            collect_pool_membership(pools, TextureRole::Color, colors_count);
        let (data_membership, data_coverage) =
            collect_pool_membership(pools, TextureRole::Data, data_count);
        let color_slots = if self.enabled || self.material_enabled {
            rank_native_pool_slots(
                self.bound_color_views.len(),
                &color_coverage,
                &self.color_slots,
            )
        } else {
            Vec::new()
        };
        let data_slots = if self.enabled || self.material_enabled {
            rank_native_pool_slots(
                self.bound_data_views.len(),
                &data_coverage,
                &self.data_slots,
            )
        } else {
            Vec::new()
        };
        let changed_slots = color_slots != self.color_slots || data_slots != self.data_slots;
        self.color_slots = color_slots;
        self.data_slots = data_slots;
        self.color_membership = color_membership;
        self.data_membership = data_membership;
        self.color_coverage = color_coverage;
        self.data_coverage = data_coverage;
        let mut color_entries =
            create_records(pools, TextureRole::Color, colors_count, &self.color_slots);
        let mut data_entries =
            create_records(pools, TextureRole::Data, data_count, &self.data_slots);
        self.color_fallback_count = compact_fallback_records(&mut color_entries) as usize;
        self.data_fallback_count = compact_fallback_records(&mut data_entries) as usize;
        for entries in [&color_entries, &data_entries] {
            for entry in entries.iter().skip(1) {
                if entry.slot_plus_one == 0 {
                    stats.fallback_count += 1;
                } else {
                    stats.native_count += 1;
                }
            }
        }
        update_records(
            device,
            queue,
            &mut self.color_buffer,
            &mut self.color_capacity,
            &mut self.color_entries,
            color_entries,
            &mut self.color_generations,
            pools,
            TextureRole::Color,
            "GPU color descriptors",
            &mut stats,
        );
        update_records(
            device,
            queue,
            &mut self.data_buffer,
            &mut self.data_capacity,
            &mut self.data_entries,
            data_entries,
            &mut self.data_generations,
            pools,
            TextureRole::Data,
            "GPU data descriptors",
            &mut stats,
        );
        stats.remapped = true;
        for role in [TextureRole::Color, TextureRole::Data] {
            let needed = self.fallback_layer_count(role);
            stats.resized |= self.indexed[role as usize].resize(device, needed);
        }
        let changed_views = self.last_view_revision != pools.view_revision();
        if (self.enabled || self.material_enabled)
            && ((self.enabled && self.group.is_none())
                || changed_slots
                || changed_views
                || stats.resized
                || stats.bind_group_rebuilt)
        {
            let dummy = self.dummy_view.as_ref().expect("dummy view");
            let colors = views_for_slots(pools, &self.color_slots, dummy);
            let data = views_for_slots(pools, &self.data_slots, dummy);
            self.bound_color_views = colors.iter().map(|v| (*v).clone()).collect();
            self.bound_data_views = data.iter().map(|v| (*v).clone()).collect();
            if self.enabled {
                let mut colors = colors;
                let mut data = data;
                colors.insert(0, self.pool_view(TextureRole::Color));
                data.insert(0, self.pool_view(TextureRole::Data));
                self.group = Some(device.create_bind_group(&BindGroupDescriptor {
                    label: Some("GPU material descriptor table"),
                    layout: self.layout.as_ref().expect("native layout"),
                    entries: &[
                        BindGroupEntry {
                            binding: 0,
                            resource: self.color_buffer.as_entire_binding(),
                        },
                        BindGroupEntry {
                            binding: 1,
                            resource: BindingResource::TextureViewArray(&colors),
                        },
                        BindGroupEntry {
                            binding: 2,
                            resource: self.data_buffer.as_entire_binding(),
                        },
                        BindGroupEntry {
                            binding: 3,
                            resource: BindingResource::TextureViewArray(&data),
                        },
                        BindGroupEntry {
                            binding: 6,
                            resource: BindingResource::Sampler(sampler),
                        },
                    ],
                }));
            }
            stats.bind_group_rebuilt = true;
        }
        self.last_view_revision = pools.view_revision();
        self.active_native_count = stats.native_count;
        self.active_fallback_count = stats.fallback_count;
        stats
    }

    /// O(dirty logical IDs) in-place descriptor updates. No full-library scan
    /// and no bind group churn for a hot-reimport that reuses its physical
    /// texture pool. Pool creation, retirement, growth, or logical count
    /// changes take the full remap path to ensure all slots remain valid.
    pub fn sync_dirty(
        &mut self,
        device: &Device,
        queue: &Queue,
        pools: &PhysicalTexturePools,
        colors_count: usize,
        data_count: usize,
        color_ids: &[usize],
        data_ids: &[usize],
        sampler: &wgpu::Sampler,
    ) -> DescriptorSyncStats {
        self.initialize_vacant_slot(queue);
        // A dirty companion may invalidate its primary even if that pool still
        // has the same slot. Republish both records in the same table update.
        if pools.grass_dirty(TextureRole::Color, color_ids)
            || pools.grass_dirty(TextureRole::Data, data_ids)
            || self.counts() != (colors_count, data_count)
            || self.color_membership.len() != colors_count
            || self.data_membership.len() != data_count
            || ((self.enabled || self.material_enabled)
                && self.last_view_revision != pools.view_revision())
        {
            return self.sync(device, queue, pools, colors_count, data_count, sampler);
        }
        // Re-imports that retain a physical pool never scan the full library.
        // Changes to pool membership adjust only their old/new coverage
        // counters; a more-popular previously unbound pool still forces a
        // full remap, even if its TextureView revision is unchanged.
        let mut next_color_coverage = self.color_coverage.clone();
        let mut next_data_coverage = self.data_coverage.clone();
        let color_changes = update_pool_coverage(
            pools,
            TextureRole::Color,
            color_ids,
            &self.color_membership,
            &mut next_color_coverage,
        );
        let data_changes = update_pool_coverage(
            pools,
            TextureRole::Data,
            data_ids,
            &self.data_membership,
            &mut next_data_coverage,
        );
        let change_slots = (self.enabled || self.material_enabled)
            && (self.color_slots
                != rank_native_pool_slots(
                    self.bound_color_views.len(),
                    &next_color_coverage,
                    &self.color_slots,
                )
                || self.data_slots
                    != rank_native_pool_slots(
                        self.bound_data_views.len(),
                        &next_data_coverage,
                        &self.data_slots,
                    ));
        let change_fallback = self.material_enabled
            && [
                (
                    TextureRole::Color,
                    color_ids,
                    &self.color_entries,
                    &self.color_slots,
                ),
                (
                    TextureRole::Data,
                    data_ids,
                    &self.data_entries,
                    &self.data_slots,
                ),
            ]
            .into_iter()
            .any(|(role, ids, entries, slots)| {
                ids.iter().any(|&id| {
                    entries.get(id + 1).is_some_and(|old| {
                        (old.slot_plus_one == 0)
                            != (record_for(pools, role, id, slots).slot_plus_one == 0)
                    })
                })
            });
        if change_slots || change_fallback {
            return self.sync(device, queue, pools, colors_count, data_count, sampler);
        }
        for (id, membership) in color_changes {
            self.color_membership[id] = membership;
        }
        for (id, membership) in data_changes {
            self.data_membership[id] = membership;
        }
        self.color_coverage = next_color_coverage;
        self.data_coverage = next_data_coverage;
        let mut stats = DescriptorSyncStats::default();
        for (role, ids, entries, generations, slots, buffer) in [
            (
                TextureRole::Color,
                color_ids,
                &mut self.color_entries,
                &mut self.color_generations,
                &self.color_slots,
                &self.color_buffer,
            ),
            (
                TextureRole::Data,
                data_ids,
                &mut self.data_entries,
                &mut self.data_generations,
                &self.data_slots,
                &self.data_buffer,
            ),
        ] {
            for &id in ids {
                if id >= entries.len().saturating_sub(1) {
                    continue;
                }
                // ID reuse can leave every address field unchanged.
                let generation = pools.logical_generation(role, id);
                if generations[id] != generation {
                    generations[id] = generation;
                    write_generations(
                        queue,
                        buffer,
                        entries[0].layer as usize,
                        id,
                        &generations[id..=id],
                        &mut stats,
                    );
                }
                let mut next = record_for(pools, role, id, slots);
                let old = &mut entries[id + 1];
                // Unchanged fallback membership must retain its compact layer
                // (a hot reimport never shifts unrelated logical IDs).
                if next.slot_plus_one == 0 {
                    next.layer = old.layer;
                }
                if *old == next {
                    continue;
                }
                queue.write_buffer(buffer, (id as u64 + 1) * DESC_BYTES, &next.to_bytes());
                stats.buffer_writes += 1;
                stats.uploaded_bytes += DESC_BYTES;
                if old.slot_plus_one == 0 {
                    self.active_fallback_count -= 1;
                } else {
                    self.active_native_count -= 1;
                }
                if next.slot_plus_one == 0 {
                    self.active_fallback_count += 1;
                } else {
                    self.active_native_count += 1;
                }
                *old = next;
            }
        }
        stats.native_count = self.active_native_count;
        stats.fallback_count = self.active_fallback_count;
        self.last_view_revision = pools.view_revision();
        stats
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unified_sampler_descriptor_keeps_one_layer_array_distinct_from_d2() {
        for slices in [1u32, 2, 256] {
            let d = GpuTextureDescriptor {
                format: 0x4000_0000 | (slices - 1) << 8 | 15,
                ..Default::default()
            };
            assert!(d.is_2d_array());
            assert_eq!(d.slice_count(), slices);
            assert_eq!(d.format_code(), 15);
        }
        let d = GpuTextureDescriptor {
            format: 15,
            ..Default::default()
        };
        assert!(!d.is_2d_array());
        let mut grass = GpuTextureDescriptor {
            format: 13,
            ..Default::default()
        };
        assert!(grass.set_grass_binding(crate::textures::GrassMode::Ga24, (1 << 22) + 1));
        assert!(
            !grass.is_2d_array(),
            "high companion ID is not a D2Array shape"
        );
        assert_eq!(grass.slice_count(), 1);
    }

    #[test]
    #[ignore = "hardware material descriptor table and R16 native pool"]
    fn unified_sampler_single_layer_native_shape_survives_pool_sharing_and_replacement() {
        use crate::scalar_texture::ScalarTexture;
        use crate::textures::{TextureAsset, TextureLibrary};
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
        let asset = |name: &str, array: bool| {
            let mut s = ScalarTexture::from_r16_levels(1, 1, vec![vec![0x34, 0x12]]).unwrap();
            s.array = array;
            TextureAsset::from_scalar(name.into(), s)
        };
        let empty = TextureLibrary::with_white_layer();
        let mut lib = TextureLibrary::with_white_layer();
        let array = lib.push_asset(asset("frames", true));
        let flat = lib.push_asset(asset("height", false));
        let mut pools = PhysicalTexturePools::default();
        let role = TextureRole::Data;
        pools.sync(&device, &queue, &empty, &lib);
        let loc = pools.location(role, array).unwrap();
        let other = pools.location(role, flat).unwrap();
        assert_eq!(
            loc.pool, other.pool,
            "identical physical storage must not consume extra view slots"
        );
        let p = [loc.pool];
        let fetch = |pool: &PhysicalTexturePools, id, slots: &[u32]| {
            record_for(pool, role, id as usize, slots)
        };
        let a = fetch(&pools, array, &p);
        assert!(a.is_2d_array());
        assert_eq!((a.format_code(), a.slice_count()), (15, 1));
        assert!(!fetch(&pools, flat, &p).is_2d_array());
        for id in [array, flat] {
            let evicted = fetch(&pools, id, &[]);
            assert_eq!(
                (evicted.format, evicted.mips, evicted.slot_plus_one),
                (255, 0, 0)
            );
        }
        let old = lib.generation(array as usize);
        lib.set_graph_asset(asset("frames", false));
        pools.sync(&device, &queue, &empty, &lib);
        assert_ne!(old, lib.generation(array as usize));
        assert_eq!(
            pools.location(role, array).unwrap(),
            loc,
            "shape-only reimport keeps allocation"
        );
        assert!(!fetch(&pools, array, &p).is_2d_array());
    }

    #[test]
    fn grass_pair_descriptor_roundtrip_preserves_native_format() {
        use crate::textures::GrassMode::{Ga12, Ga24};
        for (mode, code) in [(Ga12, 5), (Ga24, 13)] {
            let mut desc = GpuTextureDescriptor {
                format: code,
                mips: 3,
                slot_plus_one: 2,
                layer: 5,
            };
            assert!(desc.grass_binding().is_none());
            assert!(desc.set_grass_binding(mode, 0x1234));
            assert_eq!(desc.grass_binding(), Some((mode, 0x1234)));
            assert_eq!((desc.format_code(), desc.slice_count()), (code, 1));
            assert!(!desc.set_grass_binding(mode, 1 << 23));
        }
    }

    #[test]
    fn native_pool_budget_tracks_device_limits() {
        for (sampled, expected) in [
            (32, 0),
            (47, 0),
            (48, 4),
            (52, 5),
            (64, 8),
            (96, 16),
            (128, 24),
            (160, 32),
        ] {
            let limits = wgpu::Limits {
                max_sampled_textures_per_shader_stage: sampled,
                ..Default::default()
            };
            assert_eq!(fixed_slots(&limits), expected);
        }
        let limits = wgpu::Limits {
            max_sampled_textures_per_shader_stage: 128,
            max_bindings_per_bind_group: 34,
            ..Default::default()
        };
        assert_eq!(fixed_slots(&limits), 7);
    }

    #[test]
    fn popular_native_pools_displace_underused_sticky_pools() {
        let coverage = BTreeMap::from([(1, 2), (2, 1), (3, 5), (4, 7), (5, 4)]);
        // Cold start maximizes native material coverage instead of choosing
        // the first four physical pool IDs.
        assert_eq!(rank_native_pool_slots(4, &coverage, &[]), vec![4, 3, 5, 1]);
        // Promote the popular new pool 5, but preserve indices for pools
        // 1, 3 and 4: descriptor changes stay local to impacted assets.
        assert_eq!(
            rank_native_pool_slots(4, &coverage, &[1, 2, 3, 4]),
            vec![1, 5, 3, 4]
        );
        assert_eq!(
            rank_native_pool_slots(4, &coverage, &[1, 5, 3, 4]),
            vec![1, 5, 3, 4],
            "unchanged coverage must never reshuffle bound views"
        );
    }

    #[test]
    fn native_pool_ties_prefer_bound_slots_and_retirement_keeps_holes() {
        let tied = BTreeMap::from([(2, 1), (3, 1), (4, 1), (7, 1), (9, 1)]);
        assert_eq!(
            rank_native_pool_slots(4, &tied, &[4, 3, 2, 9]),
            vec![4, 3, 2, 9],
            "a newly added equal-sized pool must not evict bound peers"
        );
        let reduced = BTreeMap::from([(4, 2), (2, 1)]);
        assert_eq!(
            rank_native_pool_slots(4, &reduced, &[4, 3, 2, 9]),
            vec![4, VACANT_NATIVE_POOL, 2, VACANT_NATIVE_POOL]
        );
        let expanded = BTreeMap::from([(4, 2), (2, 1), (11, 6)]);
        assert_eq!(
            rank_native_pool_slots(
                4,
                &expanded,
                &[4, VACANT_NATIVE_POOL, 2, VACANT_NATIVE_POOL]
            ),
            vec![4, 11, 2, VACANT_NATIVE_POOL],
            "a new pool should fill the hole rather than renumber survivors"
        );
    }

    #[test]
    fn record_layout_is_stable_little_endian() {
        let entry = GpuTextureDescriptor {
            slot_plus_one: 3,
            layer: 5,
            format: 9,
            mips: 8,
        };
        let bytes = entry.to_bytes();
        assert_eq!(&bytes[0..4], &3u32.to_le_bytes());
        assert_eq!(&bytes[4..8], &5u32.to_le_bytes());
        assert_eq!(&bytes[8..12], &9u32.to_le_bytes());
        assert_eq!(&bytes[12..16], &8u32.to_le_bytes());
    }
    #[test]
    fn sparse_logical_ids_fallback_to_original_layer() {
        let pools = PhysicalTexturePools::default();
        let records = create_records(&pools, TextureRole::Color, 12, &[]);
        assert_eq!(records[0].slot_plus_one, 12);
        for i in 0..12 {
            assert_eq!(records[i + 1].layer, i as u32);
            assert_eq!(records[i + 1].slot_plus_one, 0);
        }
        assert_eq!(texture_format_code(TextureFormat::Bc7RgbaUnormSrgb), 13);
        let mut compact = records;
        assert_eq!(compact_fallback_records(&mut compact), 12);
        for (i, entry) in compact.iter().skip(1).enumerate() {
            assert_eq!(entry.layer, i as u32);
        }
    }

    /// An oversubscribed role must bind the four most populated physical
    /// pools, retain the slot of surviving pools, and rebuild descriptors
    /// after a popularity change even when no native TextureView was replaced.
    #[test]
    #[ignore = "requires hardware GPU with BC texture sampling"]
    fn native_pool_oversubscription_rebalances_without_view_reallocation_gpu() {
        use crate::textures::{
            NativeTextureFormat, NativeTextureMip, NativeTexturePayload, TextureLibrary,
        };
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .expect("hardware GPU");
        assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
        let bc = wgpu::Features::TEXTURE_COMPRESSION_BC;
        if !adapter.features().contains(bc)
            || adapter.limits().max_sampled_textures_per_shader_stage < 48
        {
            eprintln!("native BC/fixed material sampling unsupported");
            return;
        }
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("native pool oversubscription GPU test"),
            required_features: bc,
            required_limits: wgpu::Limits {
                max_sampled_textures_per_shader_stage: 48,
                ..graphon_gfx::desktop_limits(&adapter)
            },
            ..Default::default()
        }))
        .expect("native pool device");
        assert!(supports_native_material_sampling(&device));
        let make_native = |format: NativeTextureFormat| {
            let (block_width, block_height, block_bytes) = format.block_layout();
            NativeTexturePayload {
                format,
                srgb: false,
                mips: vec![NativeTextureMip {
                    width: 4,
                    height: 4,
                    bytes: vec![
                        0x55;
                        (4u32.div_ceil(block_width) * 4u32.div_ceil(block_height)) as usize
                            * block_bytes
                    ],
                }],
            }
        };
        let mut colors = TextureLibrary::with_white_layer();
        let data = TextureLibrary::with_white_layer();
        let mut families = Vec::new();
        // Five distinct physical pool keys, with only four available slots.
        // Leave extra RGBA16F fallback assets so its native pool can hold
        // four images without growing or replacing its view on reimport.
        for (family_index, (format, count)) in [
            (NativeTextureFormat::Bc1, 4),
            (NativeTextureFormat::Bc3, 2),
            (NativeTextureFormat::Bc4, 2),
            (NativeTextureFormat::Bc5, 2),
            (NativeTextureFormat::Rgba16Float, 4),
        ]
        .into_iter()
        .enumerate()
        {
            let mut ids = Vec::new();
            for index in 0..count {
                let id = colors.push(
                    format!("native-slot-{format:?}-{index}"),
                    &[15 + family_index as u8 * 45, 0, 0, 255],
                    1,
                    1,
                );
                assert!(colors.set_native_rgba_enabled(id, false));
                colors
                    .set_native_texture(id, Some(make_native(format)))
                    .unwrap();
                ids.push(id);
            }
            families.push(ids);
        }
        let mut pools = PhysicalTexturePools::default();
        assert_eq!(
            pools
                .sync(&device, &queue, &colors, &data)
                .uploaded_textures,
            14
        );
        let physical: Vec<u32> = families
            .iter()
            .map(|ids| pools.location(TextureRole::Color, ids[0]).unwrap().pool)
            .collect();
        assert_eq!(physical.iter().copied().collect::<BTreeSet<_>>().len(), 5);
        // Retire only the top two RGBA16F layers. The pool remains allocated
        // at capacity four, with two resident textures (50% occupancy).
        let retired = families[4][2..].to_vec();
        for &id in &retired {
            colors.set_native_texture(id, None).unwrap();
        }
        pools.sync_dirty(
            &device,
            &queue,
            &colors,
            &data,
            &retired.iter().map(|id| *id as usize).collect::<Vec<_>>(),
            &[],
        );
        let revision = pools.view_revision();

        // Exercise the real material array upload/rebinding path alongside the
        // standalone descriptor table: an unbound native RGBA16F texture must
        // initially receive a compact fallback layer.
        let mut frame = crate::resources::FrameResources::new(
            &device,
            TextureFormat::Bgra8UnormSrgb,
            (64, 64),
            (64, 64),
            crate::passes::gbuffer::NormalsMode::default(),
        );
        frame.ensure_textures(&device, &queue, &colors, &data);
        assert_eq!(
            frame
                .gpu_texture_descriptor(TextureRole::Color, families[4][0])
                .unwrap()
                .slot_plus_one,
            0
        );
        assert_ne!(
            frame
                .gpu_texture_descriptor(TextureRole::Color, families[3][0])
                .unwrap()
                .slot_plus_one,
            0
        );

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());
        let mut table = GpuTextureDescriptorTable::new(&device);
        let before = table.sync(&device, &queue, &pools, colors.len(), data.len(), &sampler);
        assert_eq!(before.native_count, 10);
        assert_eq!(table.color_slots, physical[..4]);
        for &id in &families[4][..2] {
            assert_eq!(
                table
                    .descriptor(TextureRole::Color, id)
                    .unwrap()
                    .slot_plus_one,
                0
            );
        }
        let stable_bc3 = table
            .descriptor(TextureRole::Color, families[1][0])
            .unwrap();
        let stable_bc4 = table
            .descriptor(TextureRole::Color, families[2][0])
            .unwrap();
        let prior_slots = table.color_slots.clone();

        // Both reimports use already allocated physical layers. Their pool
        // allocations and TextureView revisions do not change at all.
        let moved = families[0][..2].to_vec();
        for &id in &moved {
            colors
                .set_native_texture(id, Some(make_native(NativeTextureFormat::Rgba16Float)))
                .unwrap();
        }
        pools.sync_dirty(
            &device,
            &queue,
            &colors,
            &data,
            &moved.iter().map(|id| *id as usize).collect::<Vec<_>>(),
            &[],
        );
        assert_eq!(
            pools.view_revision(),
            revision,
            "priority shifts must work without view recreation"
        );
        let updated = table.sync_dirty(
            &device,
            &queue,
            &pools,
            colors.len(),
            data.len(),
            &moved.iter().map(|id| *id as usize).collect::<Vec<_>>(),
            &[],
            &sampler,
        );
        assert!(updated.bind_group_rebuilt);
        assert_eq!(updated.native_count, 10);
        assert_eq!(&table.color_slots[..3], &prior_slots[..3]);
        assert_eq!(table.color_slots[3], physical[4]);
        assert_eq!(
            table.descriptor(TextureRole::Color, families[1][0]),
            Some(stable_bc3)
        );
        assert_eq!(
            table.descriptor(TextureRole::Color, families[2][0]),
            Some(stable_bc4)
        );
        for &id in &families[3] {
            assert_eq!(
                table
                    .descriptor(TextureRole::Color, id)
                    .unwrap()
                    .slot_plus_one,
                0,
                "least-used native pool must become compact fallback"
            );
        }
        for &id in families[4][..2].iter().chain(moved.iter()) {
            assert_ne!(
                table
                    .descriptor(TextureRole::Color, id)
                    .unwrap()
                    .slot_plus_one,
                0,
                "promoted high-coverage pool must use native sampling"
            );
        }
        let fallback_layers: Vec<u32> = (0..colors.len())
            .filter_map(|id| table.descriptor(TextureRole::Color, id as u32))
            .filter(|desc| desc.slot_plus_one == 0)
            .map(|desc| desc.layer)
            .collect();
        assert_eq!(
            fallback_layers,
            (0..fallback_layers.len() as u32).collect::<Vec<_>>(),
            "old native layers must repack into contiguous RGBA fallback"
        );
        let unchanged = table.sync(&device, &queue, &pools, colors.len(), data.len(), &sampler);
        assert_eq!(unchanged.buffer_writes, 0);
        assert!(!unchanged.bind_group_rebuilt);

        // A pool displacement must also refresh actual fallback RGBA pixels.
        // The fallback count is unchanged; relying on array reallocation
        // would miss this case, and the old layer could retain stale pixels.
        let (color_uploads, _, _, _) = frame.ensure_textures(&device, &queue, &colors, &data);
        assert!(
            color_uploads > 0,
            "displaced BC5 needs an RGBA fallback upload"
        );
        let bc5_id = families[3][0];
        let fallback = frame
            .gpu_texture_descriptor(TextureRole::Color, bc5_id)
            .expect("displaced BC5 descriptor");
        assert_eq!(fallback.slot_plus_one, 0);
        assert_ne!(
            frame
                .gpu_texture_descriptor(TextureRole::Color, families[4][0])
                .unwrap()
                .slot_plus_one,
            0
        );
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("pool-arbitration fallback pixel readback"),
            size: (crate::textures::TEXTURE_SIZE * crate::textures::TEXTURE_SIZE * 4) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("pool-arbitration fallback readback"),
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: frame
                    .gpu_texture_descriptors
                    .indexed_pool(TextureRole::Color)
                    .texture(),
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: 0,
                    y: 0,
                    z: fallback.layer,
                },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(crate::textures::TEXTURE_SIZE * 4),
                    rows_per_image: Some(crate::textures::TEXTURE_SIZE),
                },
            },
            wgpu::Extent3d {
                width: crate::textures::TEXTURE_SIZE,
                height: crate::textures::TEXTURE_SIZE,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([encoder.finish()]);
        let slice = buffer.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| tx.send(result).unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        let pixels = slice.get_mapped_range().unwrap();
        assert_eq!(
            &pixels[..4],
            &[150, 0, 0, 255],
            "fallback layer must hold the displaced BC5 texture's original RGBA pixels"
        );
        drop(pixels);
        buffer.unmap();
    }

    /// Hardware test of two distinct native BC pools, a slot-zero pool,
    /// descriptor-table sampling, and retirement without stale descriptors.
    #[test]
    #[ignore = "requires GPU with native texture binding arrays and BC"]
    fn gpu_bindless_bc_sampling_and_fallback() {
        use crate::textures::{
            NativeTextureFormat, NativeTextureMip, NativeTexturePayload, TextureLibrary,
            TEXTURE_SIZE,
        };
        use wgpu::{
            BufferBindingType, CommandEncoderDescriptor, ComputePassDescriptor,
            ComputePipelineDescriptor, Extent3d, MapMode, PipelineLayoutDescriptor, PollType,
            TexelCopyBufferLayout, TexelCopyTextureInfo, TextureAspect,
        };
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .expect("hardware adapter");
        assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
        let features = wgpu::Features::TEXTURE_COMPRESSION_BC
            | wgpu::Features::TEXTURE_BINDING_ARRAY
            | wgpu::Features::SAMPLED_TEXTURE_AND_STORAGE_BUFFER_ARRAY_NON_UNIFORM_INDEXING;
        if !adapter.features().contains(features)
            || adapter.limits().max_binding_array_elements_per_shader_stage < 8
        {
            eprintln!("GPU lacks native binding-array feature pair: testing CPU fallback only");
            return;
        }
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("GPU descriptor sampling smoke"),
            required_features: features,
            required_limits: graphon_gfx::desktop_limits(&adapter),
            ..Default::default()
        }))
        .expect("bindless BC device");
        assert!(supports_native_descriptors(&device));
        let base = vec![255u8; TEXTURE_SIZE as usize * TEXTURE_SIZE as usize * 4];
        let mut colors = TextureLibrary::with_white_layer();
        let data = TextureLibrary::with_white_layer();
        let bc1_id = colors.push(
            "bc1-opaque-red".to_owned(),
            &base,
            TEXTURE_SIZE,
            TEXTURE_SIZE,
        );
        let bc5_id = colors.push("bc5-white-rg".to_owned(), &base, TEXTURE_SIZE, TEXTURE_SIZE);
        // Keep a second BC1 logical texture alive so retiring bc1_id
        // changes one descriptor without destroying the physical pool.
        let keep_bc1_id = colors.push("bc1-keep".to_owned(), &base, TEXTURE_SIZE, TEXTURE_SIZE);
        // This regression explicitly exercises the slot-zero pool after
        // BC retirement, independently from RGBA8 native residency.
        for id in [bc1_id, bc5_id, keep_bc1_id] {
            assert!(colors.set_native_rgba_enabled(id, false));
        }
        let make_native = |format, bytes| NativeTexturePayload {
            format,
            srgb: false,
            mips: vec![NativeTextureMip {
                width: 4,
                height: 4,
                bytes,
            }],
        };
        colors
            .set_native_texture(
                bc1_id,
                Some(make_native(
                    NativeTextureFormat::Bc1,
                    vec![0x00, 0xF8, 0, 0, 0, 0, 0, 0],
                )),
            )
            .unwrap();
        colors
            .set_native_texture(
                bc5_id,
                Some(make_native(
                    NativeTextureFormat::Bc5,
                    vec![255, 0, 0, 0, 0, 0, 0, 0, 255, 0, 0, 0, 0, 0, 0, 0],
                )),
            )
            .unwrap();
        colors
            .set_native_texture(
                keep_bc1_id,
                Some(make_native(
                    NativeTextureFormat::Bc1,
                    vec![0x00, 0xF8, 0, 0, 0, 0, 0, 0],
                )),
            )
            .unwrap();
        // A green texture in the last slot detects truncation of either
        // the binding array or the generated fixed-view switch.
        let slots = native_pool_slots(&device);
        for width in 2..slots {
            let id = colors.push(format!("bc1-{width}"), &[0, 0, 0, 255], 1, 1);
            let mut payload = make_native(
                NativeTextureFormat::Bc1,
                [0xe0, 0x07, 0, 0, 0, 0, 0, 0].repeat(width),
            );
            payload.mips[0].width = 4 * width as u32;
            colors.set_native_texture(id, Some(payload)).unwrap();
        }
        let last = colors.len() as u32 - 1;
        let mut pools = PhysicalTexturePools::default();
        assert_eq!(
            pools
                .sync(&device, &queue, &colors, &data)
                .uploaded_textures,
            slots + 1
        );
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor::default());
        let mut table = GpuTextureDescriptorTable::new(&device);
        let stats = table.sync(&device, &queue, &pools, colors.len(), data.len(), &sampler);
        assert_eq!(stats.native_count, slots + 1);
        let indexed = table.indexed_pool(TextureRole::Color).texture();
        queue.write_texture(
            TexelCopyTextureInfo {
                texture: indexed,
                mip_level: 0,
                origin: wgpu::Origin3d { x: 0, y: 0, z: 1 },
                aspect: TextureAspect::All,
            },
            &[0u8, 0, 255, 255].repeat(512 * 512),
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(2048),
                rows_per_image: None,
            },
            Extent3d {
                width: 512,
                height: 512,
                depth_or_array_layers: 1,
            },
        );
        assert_eq!(
            table
                .descriptor(TextureRole::Color, last)
                .unwrap()
                .slot_plus_one,
            slots as u32
        );
        assert!(stats.bind_group_rebuilt);
        assert_ne!(
            table
                .descriptor(TextureRole::Color, bc1_id)
                .unwrap()
                .slot_plus_one,
            table
                .descriptor(TextureRole::Color, bc5_id)
                .unwrap()
                .slot_plus_one
        );
        assert_eq!(
            table
                .descriptor(TextureRole::Color, 1)
                .unwrap()
                .slot_plus_one,
            0
        );
        let unchanged = table.sync(&device, &queue, &pools, colors.len(), data.len(), &sampler);
        assert_eq!(unchanged.buffer_writes, 0);
        assert!(!unchanged.bind_group_rebuilt);

        // A reimport within the same physical format uploads new BC blocks,
        // but must not re-upload the descriptor or rebuild its bind group.
        colors
            .set_native_texture(
                bc1_id,
                Some(make_native(
                    NativeTextureFormat::Bc1,
                    vec![0x00, 0xF8, 0, 0, 0, 0, 0, 0],
                )),
            )
            .unwrap();
        pools.sync_dirty(&device, &queue, &colors, &data, &[bc1_id as usize], &[]);
        let dirty = table.sync_dirty(
            &device,
            &queue,
            &pools,
            colors.len(),
            data.len(),
            &[bc1_id as usize],
            &[],
            &sampler,
        );
        assert_eq!(dirty.uploaded_bytes, 0);
        assert_eq!(dirty.generation_bytes, GENERATION_BYTES);
        assert_eq!(dirty.buffer_writes, 0);
        assert!(!dirty.bind_group_rebuilt);
        assert_eq!(dirty.native_count, stats.native_count);

        let source = format!(
            "{}\n{}",
            include_str!("../../../../shaders/material_descriptor_sampling.wgsl"),
            r#"
@group(1) @binding(0) var<storage, read_write> output: array<vec4f>;
@compute @workgroup_size(4)
fn sample_native(@builtin(global_invocation_id) id: vec3u) {

    var logical = id.x + 2u;
    if id.x == 2u { logical = 9999u; }
    if id.x == 3u { logical = __LAST__u; }
    output[id.x] = native_material_sample_level(0u, logical, vec2f(0.5, 0.5), 0.0);
}
"#
        );
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("native descriptor material sampling smoke"),
            source: wgpu::ShaderSource::Wgsl(source.replace("__LAST__", &last.to_string()).into()),
        });
        let out_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("native descriptor smoke output"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Storage { read_only: false },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("native descriptor smoke layout"),
            bind_group_layouts: &[table.layout(), Some(&out_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("native descriptor smoke"),
            layout: Some(&pipeline_layout),
            module: &module,
            entry_point: Some("sample_native"),
            compilation_options: Default::default(),
            cache: None,
        });
        let output = device.create_buffer(&BufferDescriptor {
            label: Some("native descriptor result"),
            size: 4 * DESC_BYTES,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = device.create_buffer(&BufferDescriptor {
            label: Some("native descriptor readback"),
            size: 4 * DESC_BYTES,
            usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let out_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("native descriptor output"),
            layout: &out_layout,
            entries: &[BindGroupEntry {
                binding: 0,
                resource: output.as_entire_binding(),
            }],
        });
        let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
            label: Some("native descriptor sample"),
        });
        {
            let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("native sample"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, table.bind_group(), &[]);
            pass.set_bind_group(1, &out_group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&output, 0, &readback, 0, 4 * DESC_BYTES);
        queue.submit([encoder.finish()]);
        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(MapMode::Read, move |result| tx.send(result).unwrap());
        device.poll(PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        let bytes = slice.get_mapped_range().unwrap();
        let value = |index: usize, component: usize| {
            let offset = index * DESC_BYTES as usize + component * 4;
            f32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
        };
        // BC1 solid red, BC5 RG near white, retired/slot-zero pool blue.
        assert!(
            value(0, 0) > 0.9 && value(0, 1) < 0.1,
            "BC1 sample mismatch"
        );
        assert!(
            value(1, 0) > 0.9 && value(1, 1) > 0.9,
            "BC5 sample mismatch"
        );
        assert!(
            value(2, 0) < 0.1 && value(2, 2) > 0.9,
            "RGBA fallback mismatch"
        );
        assert!(value(3, 1) > 0.9 && value(3, 0) < 0.1, "last bindless slot");
        drop(bytes);
        readback.unmap();

        // Integration: sample exactly these assets through the production
        // per-view group0 bindings and WGSL rewriting (not only the legacy
        // standalone binding_array descriptor test above).
        assert!(super::supports_native_material_sampling(&device));
        let mut frame_entries = vec![
            wgpu::BindGroupLayoutEntry {
                binding: 8,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: true },
                    view_dimension: TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 4,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 9,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: true },
                    view_dimension: TextureViewDimension::D2Array,
                    multisampled: false,
                },
                count: None,
            },
        ];
        let mut native_entries = native_material_layout_entries(&device, 8);
        for entry in &mut native_entries {
            entry.visibility = wgpu::ShaderStages::COMPUTE;
        }
        frame_entries.extend(native_entries);
        let frame_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("native production fragment/compute bindings smoke"),
            entries: &frame_entries,
        });
        let mut material_entries = vec![
            BindGroupEntry {
                binding: 8,
                resource: BindingResource::TextureView(table.pool_view(TextureRole::Color)),
            },
            BindGroupEntry {
                binding: 4,
                resource: BindingResource::Sampler(&sampler),
            },
            BindGroupEntry {
                binding: 9,
                resource: BindingResource::TextureView(table.pool_view(TextureRole::Data)),
            },
        ];
        material_entries.extend(table.material_bindings(8));
        let material_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("native production material group smoke"),
            layout: &frame_layout,
            entries: &material_entries,
        });
        let program = r#"
@group(0) @binding(3) var material_tex: texture_2d_array<f32>;
@group(0) @binding(4) var material_sampler: sampler;
@group(0) @binding(6) var material_data_tex: texture_2d_array<f32>;
@group(1) @binding(0) var<storage, read_write> output: array<vec4f>;

@compute @workgroup_size(4)
fn production_smoke(@builtin(global_invocation_id) id: vec3u) {

    var logical = id.x + 2u;
    if id.x == 2u { logical = 9999u; }
    if id.x == 3u { logical = __LAST__u; }
    output[id.x] = textureSampleLevel(material_tex, material_sampler, vec2f(0.5, 0.5), i32(logical), 0.0);
}
"#;
        let transformed = crate::resources::native_material_shader::native_material_source(
            &device,
            program.replace("__LAST__", &last.to_string()),
            crate::resources::native_material_shader::NativeMaterialPass::Frame,
        );
        assert!(transformed.contains("graphon_native_sample_level(0u, material_tex"));
        let material_module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("production native material sample smoke"),
            source: wgpu::ShaderSource::Wgsl(transformed.into()),
        });
        let native_pipeline_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("production native sample pipeline layout"),
            bind_group_layouts: &[Some(&frame_layout), Some(&out_layout)],
            immediate_size: 0,
        });
        let native_pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("production native material sample"),
            layout: Some(&native_pipeline_layout),
            module: &material_module,
            entry_point: Some("production_smoke"),
            compilation_options: Default::default(),
            cache: None,
        });
        let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
            label: Some("production native material sample dispatch"),
        });
        {
            let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("production native sample"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&native_pipeline);
            pass.set_bind_group(0, &material_group, &[]);
            pass.set_bind_group(1, &out_group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&output, 0, &readback, 0, 4 * DESC_BYTES);
        queue.submit([encoder.finish()]);
        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(MapMode::Read, move |result| tx.send(result).unwrap());
        device.poll(PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        let pixels = slice.get_mapped_range().unwrap();
        let component = |row: usize, channel: usize| {
            let start = row * 16 + channel * 4;
            f32::from_le_bytes(pixels[start..start + 4].try_into().unwrap())
        };
        assert!(
            component(0, 0) > 0.9 && component(0, 1) < 0.1,
            "production BC1"
        );
        assert!(
            component(1, 0) > 0.9 && component(1, 1) > 0.9,
            "production BC5"
        );
        assert!(
            component(2, 0) < 0.1 && component(2, 2) > 0.9,
            "production fallback"
        );
        assert!(
            component(3, 1) > 0.9 && component(3, 0) < 0.1,
            "last fixed slot"
        );
        drop(pixels);
        readback.unmap();
        drop(material_group);
        drop(material_entries);

        colors.set_native_texture(bc1_id, None).unwrap();
        pools.sync_dirty(&device, &queue, &colors, &data, &[bc1_id as usize], &[]);
        let update = table.sync_dirty(
            &device,
            &queue,
            &pools,
            colors.len(),
            data.len(),
            &[bc1_id as usize],
            &[],
            &sampler,
        );
        assert_eq!(update.buffer_writes, 1);
        assert_eq!(update.uploaded_bytes, DESC_BYTES);
        assert_eq!(update.native_count, slots);
        assert!(
            update.resized && update.bind_group_rebuilt,
            "the promoted indexed slot must be rebound after growing"
        );
        assert_eq!(
            table
                .descriptor(TextureRole::Color, bc1_id)
                .unwrap()
                .slot_plus_one,
            0
        );
        assert_eq!(
            table
                .descriptor(TextureRole::Color, bc5_id)
                .unwrap()
                .slot_plus_one,
            2
        );
        colors.set_native_texture(keep_bc1_id, None).unwrap();
        pools.sync_dirty(
            &device,
            &queue,
            &colors,
            &data,
            &[keep_bc1_id as usize],
            &[],
        );
        let retired = table.sync_dirty(
            &device,
            &queue,
            &pools,
            colors.len(),
            data.len(),
            &[keep_bc1_id as usize],
            &[],
            &sampler,
        );
        assert_eq!(retired.native_count, slots - 1);
        assert!(
            retired.bind_group_rebuilt,
            "retiring the last texture from a pool must rebind the view array"
        );
        assert_eq!(
            table
                .descriptor(TextureRole::Color, bc5_id)
                .unwrap()
                .slot_plus_one,
            2,
            "surviving BC5 pool keeps its original binding slot after BC1 retirement"
        );
    }
}
