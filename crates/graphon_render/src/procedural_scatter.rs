//! Persistent GPU procedural scatter generation. The normal rendering path never
//! maps generated records to the CPU. Tile descriptions, not per-blade matrices,
//! are the CPU input; outputs use the canonical Object ABI shared by all passes.
use graphon_runtime_config::Key as RuntimeKey;
use std::mem::size_of;
use std::num::NonZeroU64;
use wgpu::{
    BindGroup, BindGroupLayout, BindingResource, Buffer, BufferBinding, BufferBindingType,
    BufferDescriptor, BufferUsages, ComputePipeline, Device, Queue, ShaderStages, Texture,
    TextureView,
};

pub const SCATTER_RECORD_BYTES: u64 = crate::resources::INSTANCE_RECORD_SIZE;
pub const SCATTER_WORKGROUP: u32 = 64;

/// The eight vec4 words are a stable, 128-byte storage-buffer ABI.
/// Candidate ranges are sorted and contiguous, independent of GPU scheduling.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScatterTile {
    pub id_seed_version: [u32; 4],
    pub slots: [u32; 4],
    pub surface: [u32; 4],
    pub origin_extent: [f32; 4],
    pub height_slope: [f32; 4],
    pub scale_yaw: [f32; 4],
    pub density_wind: [f32; 4],
    pub mask_uv: [f32; 4],
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScatterVariant {
    pub indices: [u32; 4],
    pub weights: [f32; 4],
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScatterTriangle {
    pub a: [f32; 4],
    pub b: [f32; 4],
    pub c: [f32; 4],
}

/// 32-byte GPU sparse mask/individual override. Mode 0: density paint,
/// 1: erase, 2: exclusion, 3: virtual (TileId,LocalId) override.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScatterEdit {
    pub values: [f32; 4],
    pub controls: [u32; 4],
}
/// Template records are CPU packed once per material/mesh variant; the kernel
/// reproduces all draw-pass fields without a per-candidate CPU InstanceSnapshot.
pub type ScatterTemplate = [f32; (SCATTER_RECORD_BYTES / 4) as usize];

#[derive(Default, Debug, Clone)]
pub struct ScatterScene {
    pub tiles: Vec<ScatterTile>,
    pub variants: Vec<ScatterVariant>,
    pub triangles: Vec<ScatterTriangle>,
    pub templates: Vec<ScatterTemplate>,
    pub edits: Vec<ScatterEdit>,
}

impl ScatterScene {
    pub fn candidate_count(&self) -> u64 {
        self.tiles.iter().map(|tile| u64::from(tile.slots[1])).sum()
    }

    /// Avoid scheduling GPU camera visibility when every tile is necessarily
    /// conservative/fail-open (Shader Graph, wind, mesh-surface scatter).
    /// This examines only small tile/variant descriptors, never grass objects.
    fn has_camera_cullable_tiles(&self) -> bool {
        self.tiles.iter().any(|tile| {
            if tile.slots[1] == 0
                || tile.surface[0] > 1
                || tile.density_wind[1] != 0.0
                || tile.density_wind[2] != 0.0
            {
                return false;
            }
            let start = tile.slots[2] as usize;
            let Some(end) = start.checked_add(tile.slots[3] as usize) else {
                return false;
            };
            self.variants.get(start..end).is_some_and(|variants| {
                !variants.is_empty()
                    && variants
                        .iter()
                        .all(|variant| variant.indices[2] == 0 && variant.indices[3] == 0)
            })
        })
    }

    /// One renderer-visible mesh/region per tile keeps indirect list capacity
    /// bounded by actual candidate count, even when GPU LOD is enabled.
    pub fn render_memberships(&self) -> Result<Vec<(u32, u32, u32)>, String> {
        let mut result = Vec::with_capacity(self.tiles.len());
        for tile in &self.tiles {
            if tile.slots[3] != 1 {
                return Err(
                    "renderable GPU scatter requires one mesh variant per tile subrange".into(),
                );
            }
            let variant = self
                .variants
                .get(tile.slots[2] as usize)
                .ok_or_else(|| "scatter tile refers to an invalid variant".to_string())?;
            let template = self
                .templates
                .get(variant.indices[0] as usize)
                .ok_or_else(|| "scatter variant lacks its Object template".to_string())?;
            let shader_graph_uid =
                u64::from(variant.indices[2]) | (u64::from(variant.indices[3]) << 32);
            if shader_graph_uid != 0 {
                // SG procedural instances use GPU-generated GraphDraw index
                // slots. Never route them through the default PBR culler.
                continue;
            }
            if template[58] > 0.5 {
                return Err(
                    "scatter non-base-pass or sectioned variant requires CPU compatibility rendering"
                        .into(),
                );
            }
            let mesh = template[64];
            if !mesh.is_finite() || mesh < 0.0 || mesh >= u32::MAX as f32 {
                return Err("scatter template contains an invalid mesh id".into());
            }
            let region = if template[66] > 0.5 {
                1
            } else if template[80] > 0.5 {
                2
            } else {
                0
            };
            result.push((mesh as u32, region, tile.slots[1]));
        }
        Ok(result)
    }

    /// An asset edit only invalidates tiles that reference the modified source.
    /// Input buffers may be reuploaded as a whole; unrelated Object slots remain
    /// resident and are never regenerated just because another variant changed.
    fn tile_sources_changed(&self, previous: &Self, tile: &ScatterTile) -> bool {
        let start = tile.slots[2] as usize;
        let Some(end) = start.checked_add(tile.slots[3] as usize) else {
            return true;
        };
        let (Some(new_variants), Some(old_variants)) = (
            self.variants.get(start..end),
            previous.variants.get(start..end),
        ) else {
            return true;
        };
        for (variant, old_variant) in new_variants.iter().zip(old_variants) {
            // weights.yz hold GPU edit-range offsets. Changing the number of
            // edits in one tile can move later offsets without invalidating
            // the actual instances belonging to untouched tiles.
            if variant.indices != old_variant.indices
                || variant.weights[0] != old_variant.weights[0]
                || variant.weights[3] != old_variant.weights[3]
            {
                return true;
            }
            let edit_range = |item: &ScatterVariant| {
                let first = item.weights[1].to_bits() as usize;
                let count = item.weights[2].to_bits() as usize;
                first.checked_add(count).and_then(|end| Some(first..end))
            };
            let (Some(new_range), Some(old_range)) = (edit_range(variant), edit_range(old_variant))
            else {
                return true;
            };
            if self.edits.get(new_range) != previous.edits.get(old_range) {
                return true;
            }
            let index = variant.indices[0] as usize;
            if self.templates.get(index) != previous.templates.get(index) {
                return true;
            }
        }
        if tile.surface[0] == 2 {
            let first = tile.surface[1] as usize;
            let Some(last) = first.checked_add(tile.surface[2] as usize) else {
                return true;
            };
            if self.triangles.get(first..last) != previous.triangles.get(first..last) {
                return true;
            }
        }
        false
    }
}
#[derive(Default, Debug, Clone, Copy)]
pub struct ScatterMetrics {
    pub scatter_tile_count: u32,
    pub scatter_generated_instances: u32, // potential candidates, not post-mask winners
    pub scatter_cpu_update_ms: f32,
    pub scatter_gpu_resident_bytes: u64,
    pub scatter_cpu_instance_count: u32,
    pub scatter_dirty_tiles: u32,
    pub scatter_regenerated_tiles: u32,
    pub scatter_overflow_count: u64,
    pub scatter_generation_dispatches: u32,
    /// Last completed GPU timestamp for a dirty-tile regeneration batch.
    /// It is not a per-frame duration (use scatter_generation_dispatches
    /// to distinguish idle frames). None means unavailable/pending.
    pub scatter_generation_gpu_ms: Option<f32>,
    /// Accepted instances from tiny asynchronous GPU counter readback.
    /// Never obtained by mapping the actual generated instance buffer.
    pub scatter_active_instances: Option<u32>,
}

/// One GPU Shader Graph draw-list segment. This is a per-tile-chunk
/// description, NOT a CPU-created array of per-blade instance indices.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScatterGraphSpan {
    pub first_object: u32,
    pub first_candidate: u32,
    pub output_word: u32,
    pub count: u32,
}

/// Only data changes cause generation dispatches. A one-time settle on the next
/// frame zeros temporal motion for regenerated tiles without per-frame work.
#[derive(Debug)]
pub struct GpuScatter {
    layout: BindGroupLayout,
    pipeline: ComputePipeline,
    graph_layout: BindGroupLayout,
    graph_pipeline: ComputePipeline,
    // Shared canonical Object data; no duplicate CPU instance list.
    visibility_layout: BindGroupLayout,
    visibility_pipelines: [ComputePipeline; 2],
    original_movement: ResidentBuffer,
    tile_state: ResidentBuffer,
    visibility_uniform: ResidentBuffer,
    graph_spans: ResidentBuffer,
    tiles: ResidentBuffer,
    variants: ResidentBuffer,
    triangles: ResidentBuffer,
    templates: ResidentBuffer,
    uniform: ResidentBuffer,
    counters: Buffer,
    /// Only 24 bytes are copied back asynchronously: two atomic counters
    /// and two GPU timestamp ticks. No generated Object records are mapped.
    telemetry_staging: Buffer,
    telemetry_query: Option<wgpu::QuerySet>,
    telemetry_resolve: Option<Buffer>,
    telemetry_armed: bool,
    telemetry_rx: Option<std::sync::mpsc::Receiver<Result<(), wgpu::BufferAsyncError>>>,
    telemetry_period_ns: f32,
    last_generation_gpu_ms: Option<f32>,
    last_active_instances: Option<u32>,
    heightmap: Texture,
    masks: Texture,
    heightmap_view: TextureView,
    masks_view: TextureView,
    real_heightmap: bool,
    real_masks: bool,
    last: ScatterScene,
    last_base: u32,
    last_target_capacity: u64,
    last_scene_serial: u64,
    pending_settle: Vec<usize>,
    overflow_count: u64,
    total_generated: u32,
}

#[derive(Debug)]
struct ResidentBuffer {
    buffer: Buffer,
    capacity_bytes: u64,
    usage: BufferUsages,
    name: &'static str,
}

impl ResidentBuffer {
    fn new(device: &Device, name: &'static str, usage: BufferUsages) -> Self {
        let capacity_bytes = 16u64;
        let buffer = device.create_buffer(&BufferDescriptor {
            label: Some(name),
            size: capacity_bytes,
            usage,
            mapped_at_creation: false,
        });
        Self {
            buffer,
            capacity_bytes,
            usage,
            name,
        }
    }
    fn ensure(&mut self, device: &Device, needed: u64) -> Result<bool, String> {
        if needed <= self.capacity_bytes {
            return Ok(false);
        }
        let limit = device.limits().max_buffer_size.min(
            u64::from(device.limits().max_storage_buffer_binding_size)
                .max(u64::from(device.limits().max_uniform_buffer_binding_size)),
        );
        let size = needed
            .checked_next_power_of_two()
            .unwrap_or(limit)
            .min(limit);
        if needed > size {
            return Err(format!(
                "scatter buffer {} requires {} bytes, device limit {}",
                self.name, needed, limit
            ));
        }
        self.buffer = device.create_buffer(&BufferDescriptor {
            label: Some(self.name),
            size,
            usage: self.usage,
            mapped_at_creation: false,
        });
        self.capacity_bytes = size;
        Ok(true)
    }
    fn upload<T: Copy>(&self, queue: &Queue, data: &[T]) {
        if data.is_empty() {
            return;
        }
        // Every caller supplies a repr(C) type containing only initialized
        // four-byte scalar arrays. No padding or uninitialized bytes are read.
        let bytes = unsafe {
            std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), std::mem::size_of_val(data))
        };
        queue.write_buffer(&self.buffer, 0, bytes);
    }
}

fn storage_entry(binding: u32, writable: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: BufferBindingType::Storage {
                read_only: !writable,
            },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}
fn byte_count<T>(values: &[T]) -> Result<u64, String> {
    (values.len() as u64)
        .checked_mul(size_of::<T>() as u64)
        .ok_or_else(|| "scatter input buffer byte count overflow".into())
}
/// One stable range of local IDs mapped to a hardware-bounded dispatch.
/// Chunks are planned by tile, not GPU thread scheduling or camera location.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ScatterDispatchChunk {
    tile_index: usize,
    first_candidate: u32,
    count: u32,
    preserve_previous: bool,
}

fn scatter_dispatch_chunks(
    scene: &ScatterScene,
    previous: &ScatterScene,
    preserve_global: bool,
    max_candidates: u32,
) -> Vec<ScatterDispatchChunk> {
    assert!(max_candidates > 0);
    let mut chunks = Vec::new();
    for (tile_index, tile) in scene.tiles.iter().enumerate() {
        let preserve_previous = preserve_global
            && previous.tiles.get(tile_index).is_some_and(|old| {
                old.id_seed_version[0..2] == tile.id_seed_version[0..2]
                    && old.slots[0..2] == tile.slots[0..2]
            });
        let mut local = 0u32;
        while local < tile.slots[1] {
            let count = (tile.slots[1] - local).min(max_candidates);
            chunks.push(ScatterDispatchChunk {
                tile_index,
                first_candidate: tile.slots[0] + local,
                count,
                preserve_previous,
            });
            local += count;
        }
    }
    chunks
}

impl GpuScatter {
    pub fn new(device: &Device, queue: &Queue) -> Self {
        let mut entries = vec![
            storage_entry(0, false),
            storage_entry(1, false),
            storage_entry(2, true),
            storage_entry(3, false),
            storage_entry(4, false),
            storage_entry(5, true),
        ];
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: 6,
            visibility: ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: true,
                min_binding_size: NonZeroU64::new(32),
            },
            count: None,
        });
        for binding in [7u32, 8] {
            entries.push(wgpu::BindGroupLayoutEntry {
                binding,
                visibility: ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: if binding == 7 {
                        wgpu::TextureViewDimension::D2
                    } else {
                        wgpu::TextureViewDimension::D2Array
                    },
                    multisampled: false,
                },
                count: None,
            });
        }
        // One extra storage binding snapshots each generated candidate's
        // template movement flag; camera tile culling restores it each frame.
        entries.push(storage_entry(9, true));
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("procedural scatter generator layout"),
            entries: &entries,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("procedural scatter WGSL"),
            source: wgpu::ShaderSource::Wgsl(
                crate::resources::resolve_imports(include_str!(
                    "../../../shaders/scatter_generate.wgsl"
                ))
                .into(),
            ),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("procedural scatter generator pipeline layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("procedural scatter generator"),
            layout: Some(&pipeline_layout),
            module: &shader,
            entry_point: Some("cs_scatter_generate"),
            compilation_options: Default::default(),
            cache: None,
        });
        let heightmap = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("scatter default heightmap"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let masks = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("scatter default density and exclusion masks"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 2,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &heightmap,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &[0u8; 4],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &masks,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &[255, 0, 0, 255, 255, 0, 0, 255],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 2,
            },
        );
        let heightmap_view = heightmap.create_view(&Default::default());
        let masks_view = masks.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });
        let usage = BufferUsages::STORAGE | BufferUsages::COPY_DST;
        let counters = device.create_buffer(&BufferDescriptor {
            label: Some("scatter generated and overflow counters"),
            size: 16,
            usage: usage | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let telemetry_staging = device.create_buffer(&BufferDescriptor {
            label: Some("scatter compact async GPU counters/timestamps"),
            size: 24,
            usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let (telemetry_query, telemetry_resolve) =
            if device.features().contains(wgpu::Features::TIMESTAMP_QUERY) {
                let queries = device.create_query_set(&wgpu::QuerySetDescriptor {
                    label: Some("scatter GPU generation timestamp query"),
                    ty: wgpu::QueryType::Timestamp,
                    count: 2,
                });
                let resolve = device.create_buffer(&BufferDescriptor {
                    label: Some("scatter GPU generation timestamp resolve"),
                    size: 16,
                    usage: BufferUsages::QUERY_RESOLVE | BufferUsages::COPY_SRC,
                    mapped_at_creation: false,
                });
                (Some(queries), Some(resolve))
            } else {
                (None, None)
            };
        let graph_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scatter Shader Graph virtual index layout"),
            entries: &[storage_entry(0, false), storage_entry(1, true)],
        });
        let graph_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("scatter Shader Graph index layout"),
                bind_group_layouts: &[Some(&graph_layout)],
                immediate_size: 0,
            });
        let graph_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("scatter Shader Graph GPU index generator"),
            source: wgpu::ShaderSource::Wgsl(
                include_str!("../../../shaders/scatter_graph_indices.wgsl").into(),
            ),
        });
        let graph_pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("scatter Shader Graph virtual draw indices"),
            layout: Some(&graph_pipeline_layout),
            module: &graph_shader,
            entry_point: Some("cs_scatter_graph_indices"),
            compilation_options: Default::default(),
            cache: None,
        });
        let mut visibility_entries = (0..6)
            .map(|binding| storage_entry(binding, binding == 0 || binding == 5))
            .collect::<Vec<_>>();
        visibility_entries.push(wgpu::BindGroupLayoutEntry {
            binding: 6,
            visibility: ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: NonZeroU64::new(80),
            },
            count: None,
        });
        let visibility_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("GPU scatter camera tile visibility layout"),
            entries: &visibility_entries,
        });
        let visibility_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("GPU scatter camera tile visibility WGSL"),
            source: wgpu::ShaderSource::Wgsl(
                crate::resources::resolve_imports(include_str!(
                    "../../../shaders/scatter_visibility.wgsl"
                ))
                .into(),
            ),
        });
        let visibility_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("GPU scatter camera tile visibility pipeline layout"),
                bind_group_layouts: &[Some(&visibility_layout)],
                immediate_size: 0,
            });
        let visibility_pipelines = ["cs_classify_tiles", "cs_apply_tile_visibility"].map(|entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&visibility_pipeline_layout),
                module: &visibility_shader,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        });

        Self {
            layout,
            pipeline,
            graph_layout,
            graph_pipeline,
            visibility_layout,
            visibility_pipelines,
            original_movement: ResidentBuffer::new(
                device,
                "scatter original candidate movement",
                usage,
            ),
            tile_state: ResidentBuffer::new(device, "scatter camera tile status", usage),
            visibility_uniform: ResidentBuffer::new(
                device,
                "scatter camera visibility uniforms",
                BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            ),
            graph_spans: ResidentBuffer::new(device, "scatter graph-slot commands", usage),
            tiles: ResidentBuffer::new(device, "scatter tile database", usage),
            variants: ResidentBuffer::new(device, "scatter variant database", usage),
            triangles: ResidentBuffer::new(device, "scatter surface triangle database", usage),
            templates: ResidentBuffer::new(device, "scatter object prototypes", usage),
            uniform: ResidentBuffer::new(
                device,
                "scatter dirty tile uniforms",
                BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            ),
            counters,
            telemetry_staging,
            telemetry_query,
            telemetry_resolve,
            telemetry_armed: false,
            telemetry_rx: None,
            telemetry_period_ns: queue.get_timestamp_period(),
            last_generation_gpu_ms: None,
            last_active_instances: None,
            heightmap,
            masks,
            heightmap_view,
            masks_view,
            real_heightmap: false,
            real_masks: false,
            last: ScatterScene::default(),
            last_base: u32::MAX,
            last_target_capacity: 0,
            last_scene_serial: u64::MAX,
            pending_settle: Vec::new(),
            overflow_count: 0,
            total_generated: 0,
        }
    }

    /// The caller retains the texture. Updated texture data must be paired with
    /// a new tile generation/version to invalidate previous placements.
    pub fn set_heightmap(&mut self, view: &TextureView) {
        self.heightmap_view = view.clone();
        self.real_heightmap = true;
        self.last_scene_serial = u64::MAX;
    }
    pub fn set_masks(&mut self, view: &TextureView) {
        self.masks_view = view.clone();
        self.real_masks = true;
        self.last_scene_serial = u64::MAX;
    }
    /// The second frame after an edit settles the previous transform for MV.
    pub fn has_pending_settle(&self) -> bool {
        !self.pending_settle.is_empty()
    }

    /// Called only after queue submission. The 24-byte staging buffer
    /// contains aggregate counters + timestamp ticks, never instances.
    pub fn begin_telemetry_map(&mut self) {
        if !self.telemetry_armed {
            return;
        }
        assert!(
            self.telemetry_rx.is_none(),
            "scatter readback slot still mapped"
        );
        self.telemetry_armed = false;
        let (sender, receiver) = std::sync::mpsc::channel();
        self.telemetry_staging
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let _ = sender.send(result);
            });
        self.telemetry_rx = Some(receiver);
    }

    /// Nonblocking aggregate readback, once per changed tile dispatch. An
    /// actual GPU overflow is surfaced as an error, never silently dropped.
    fn poll_telemetry(&mut self) {
        let Some(receiver) = self.telemetry_rx.as_ref() else {
            return;
        };
        match receiver.try_recv() {
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(error) => panic!("GPU scatter telemetry disconnected: {error}"),
            Ok(Err(error)) => panic!("GPU scatter telemetry map failed: {error}"),
            Ok(Ok(())) => {}
        }
        self.telemetry_rx.take();
        let data = self
            .telemetry_staging
            .slice(..)
            .get_mapped_range()
            .expect("scatter GPU aggregate telemetry mapped");
        let active = u32::from_le_bytes(data[0..4].try_into().unwrap());
        let overflow = u32::from_le_bytes(data[4..8].try_into().unwrap());
        if self.telemetry_query.is_some() {
            let begin = u64::from_le_bytes(data[8..16].try_into().unwrap());
            let end = u64::from_le_bytes(data[16..24].try_into().unwrap());
            if end >= begin {
                self.last_generation_gpu_ms =
                    Some((end - begin) as f32 * self.telemetry_period_ns * 0.000_001);
            }
        }
        drop(data);
        self.telemetry_staging.unmap();
        self.last_active_instances = Some(active);
        self.overflow_count = self.overflow_count.saturating_add(u64::from(overflow));
        assert_eq!(
            overflow, 0,
            "GPU scatter detected {overflow} candidate buffer overflows; refusing silent truncation"
        );
    }

    /// Fill the existing Shader Graph camera/shadow draw slots on the GPU.
    /// No CPU array of instance indices is created or uploaded; commands
    /// contain one 16-byte span per 256-candidate draw chunk.
    /// Call from FrameUploads::encode_after_upload so any CPU cull-buffer
    /// writes execute before this compute pass in the same submission.
    #[allow(clippy::too_many_arguments)]
    pub fn encode_graph_slots(
        &mut self,
        device: &Device,
        queue: &Queue,
        encoder: &mut wgpu::CommandEncoder,
        target: &Buffer,
        first_object: u32,
        object_capacity: u64,
        spans: &[ScatterGraphSpan],
    ) -> Result<(), String> {
        if spans.is_empty() {
            return Ok(());
        }
        let max_rows = device.limits().max_compute_workgroups_per_dimension;
        if spans.len() as u64 > u64::from(max_rows) {
            return Err(format!(
                "scatter SG has {} draw spans, GPU supports {} workgroup rows",
                spans.len(),
                max_rows
            ));
        }
        let target_words = target.size() / 4;
        let max_storage = u64::from(device.limits().max_storage_buffer_binding_size);
        if target.size() > max_storage {
            return Err(format!(
                "scatter SG cull buffer {} exceeds GPU storage binding limit {}",
                target.size(),
                max_storage
            ));
        }
        for command in spans {
            let end = u64::from(command.output_word) + u64::from(command.count);
            let final_object = u64::from(first_object)
                + u64::from(command.first_candidate)
                + u64::from(command.count);
            if command.count == 0
                || command.count > 256
                || end > target_words
                || final_object > object_capacity
                || command.first_object != first_object
            {
                return Err(format!("invalid scatter SG draw-list command {command:?}"));
            }
        }
        let needed = byte_count(spans)?;
        self.graph_spans.ensure(device, needed)?;
        self.graph_spans.upload(queue, spans);
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("GPU procedural Shader Graph draw-index bindings"),
            layout: &self.graph_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.graph_spans.buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: target.as_entire_binding(),
                },
            ],
        });
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("GPU procedural Shader Graph draw-list index fill"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.graph_pipeline);
        pass.set_bind_group(0, &bind, &[]);
        pass.dispatch_workgroups(4, spans.len() as u32, 1);
        Ok(())
    }

    pub fn default_surface_bytes(&self) -> u64 {
        // Both immutable one-texel defaults are retained by the GPU.
        let _ = (&self.heightmap, &self.masks);
        12
    }

    fn validate(
        &self,
        device: &Device,
        scene: &ScatterScene,
        first_object: u32,
        target_capacity: u64,
    ) -> Result<u32, String> {
        if size_of::<ScatterTile>() != 128
            || size_of::<ScatterVariant>() != 32
            || size_of::<ScatterTriangle>() != 48
            || size_of::<ScatterTemplate>() != 336
        {
            return Err("scatter host/shader ABI size mismatch".into());
        }
        let mut count = 0u32;
        let mut last_id = std::collections::HashSet::new();
        for tile in &scene.tiles {
            let id = (tile.id_seed_version[0], tile.id_seed_version[1]);
            if !last_id.insert(id) {
                return Err("scatter tile IDs must be unique".into());
            }
            if tile.slots[0] != count {
                return Err(
                    "scatter tile candidate offsets must be packed in ascending order".into(),
                );
            }
            count = count
                .checked_add(tile.slots[1])
                .ok_or_else(|| "scatter candidate count exceeds u32".to_string())?;
            if !tile.origin_extent.iter().all(|v| v.is_finite())
                || !tile.height_slope.iter().all(|v| v.is_finite())
                || !tile.scale_yaw.iter().all(|v| v.is_finite())
                || !tile.density_wind.iter().all(|v| v.is_finite())
                || !tile.mask_uv.iter().all(|v| v.is_finite())
                || tile.origin_extent[2] <= 0.0
                || tile.origin_extent[3] <= 0.0
                || tile.scale_yaw[0] <= 0.0
                || tile.scale_yaw[1] < tile.scale_yaw[0]
                || tile.height_slope[0] > tile.height_slope[1]
                || tile.height_slope[2] < tile.height_slope[3]
            {
                return Err(format!(
                    "scatter tile {id:?} has invalid geometry or restrictions"
                ));
            }
            if tile.surface[0] > 2
                || (tile.surface[0] == 1 && !self.real_heightmap)
                || (tile.surface[0] == 2 && tile.surface[2] == 0)
                || (tile.surface[3] & 3 != 0 && !self.real_masks)
            {
                return Err(format!(
                    "scatter tile {id:?} requires an unavailable surface or mask"
                ));
            }
            if tile.surface[0] == 2
                && (tile.surface[1] as usize)
                    .checked_add(tile.surface[2] as usize)
                    .is_none_or(|end| end > scene.triangles.len())
            {
                return Err(format!("scatter tile {id:?} triangle range is invalid"));
            }
            if (tile.slots[2] as usize)
                .checked_add(tile.slots[3] as usize)
                .is_none_or(|end| tile.slots[3] == 0 || end > scene.variants.len())
            {
                return Err(format!("scatter tile {id:?} has invalid variant range"));
            }
            let mut last_weight = 0.0f32;
            for variant in
                &scene.variants[tile.slots[2] as usize..(tile.slots[2] + tile.slots[3]) as usize]
            {
                if variant.indices[0] as usize >= scene.templates.len()
                    || !variant.weights[0].is_finite()
                    || variant.weights[0] < last_weight
                    || variant.weights[0] > 1.0
                {
                    return Err(format!("scatter tile {id:?} variant weights are invalid"));
                }
                last_weight = variant.weights[0];
            }
            if last_weight < 1.0 - 1e-5 {
                return Err(format!("scatter tile {id:?} variant weights must sum to 1"));
            }
        }
        if u64::from(first_object) + u64::from(count) > target_capacity {
            return Err(format!(
                "scatter needs {} Object slots from {}, capacity {}; refusing silent GPU truncation",
                count, first_object, target_capacity
            ));
        }
        let limits = device.limits();
        let storage_limit =
            u64::from(limits.max_storage_buffer_binding_size).min(limits.max_buffer_size);
        for (what, bytes) in [
            ("tiles", byte_count(&scene.tiles)?),
            ("variants", byte_count(&scene.variants)?),
            ("triangles", byte_count(&scene.triangles)?),
            ("templates", byte_count(&scene.templates)?),
        ] {
            if bytes > storage_limit {
                return Err(format!(
                    "scatter {what}: {bytes} bytes exceeds GPU storage-buffer limit {storage_limit}"
                ));
            }
        }
        Ok(count)
    }

    fn binding_group(&self, device: &Device, output: &Buffer) -> BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("GPU scatter tile generation bindings"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: self.tiles.buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.templates.buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: output.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: self.triangles.buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: self.variants.buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: self.counters.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: BindingResource::Buffer(BufferBinding {
                        buffer: &self.uniform.buffer,
                        offset: 0,
                        size: NonZeroU64::new(32),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: BindingResource::TextureView(&self.heightmap_view),
                },
                wgpu::BindGroupEntry {
                    binding: 8,
                    resource: BindingResource::TextureView(&self.masks_view),
                },
                wgpu::BindGroupEntry {
                    binding: 9,
                    resource: self.original_movement.buffer.as_entire_binding(),
                },
            ],
        })
    }

    /// Encode dirty-tile regeneration *before* all GPU cull/indirect and shadow passes.
    /// This does no GPU -> CPU readback. A changed output buffer or scene serial
    /// forces complete regeneration; otherwise only changed tiles are processed.
    #[allow(clippy::too_many_arguments)]
    pub fn encode(
        &mut self,
        device: &Device,
        queue: &Queue,
        encoder: &mut wgpu::CommandEncoder,
        target: &Buffer,
        target_capacity: u64,
        first_object: u32,
        scene_serial: u64,
        scene: &ScatterScene,
    ) -> Result<ScatterMetrics, String> {
        let start = std::time::Instant::now();
        self.poll_telemetry();
        let count = match self.validate(device, scene, first_object, target_capacity) {
            Ok(value) => value,
            Err(e) => {
                self.overflow_count = self.overflow_count.saturating_add(1);
                return Err(e);
            }
        };
        // A newly allocated movement history buffer has no valid previous
        // candidate values. Regenerate all tiles before camera culling.
        let movement_resized = self
            .original_movement
            .ensure(device, u64::from(count).saturating_mul(4).max(4))?;
        let reallocate_target = movement_resized
            || self.last_target_capacity != target_capacity
            || self.last_base != first_object
            || self.last_scene_serial != scene_serial;
        let shared_input_changed = self.last.templates != scene.templates
            || self.last.variants != scene.variants
            || self.last.triangles != scene.triangles;
        let dirty: Vec<usize> = scene
            .tiles
            .iter()
            .enumerate()
            .filter_map(|(idx, tile)| {
                (reallocate_target
                    || self.last.tiles.get(idx) != Some(tile)
                    || (shared_input_changed && scene.tile_sources_changed(&self.last, tile)))
                .then_some(idx)
            })
            .collect();
        let uniform_stride = u64::from(device.limits().min_uniform_buffer_offset_alignment.max(32));
        // A single tile may exceed the hardware X-dispatch limit. Every chunk
        // has its own uniform offset; candidate identity is still Tile/Local.
        let max_dispatch = device
            .limits()
            .max_compute_workgroups_per_dimension
            .checked_mul(SCATTER_WORKGROUP)
            .ok_or_else(|| "scatter workgroup limit exceeds u32 candidate range".to_string())?;
        if max_dispatch == 0 {
            return Err("GPU reports zero compute workgroups per dimension".into());
        }
        let chunks = scatter_dispatch_chunks(scene, &self.last, !reallocate_target, max_dispatch);
        let uniform_bytes = (chunks.len() as u64)
            .checked_mul(uniform_stride)
            .and_then(|n| n.checked_mul(2))
            .ok_or_else(|| "scatter tile uniform offset overflow".to_string())?;
        if uniform_bytes > device.limits().max_buffer_size || uniform_bytes > u64::from(u32::MAX) {
            return Err("scatter tile uniform dynamic offset exceeds GPU buffer limit".into());
        }
        if reallocate_target || self.last.tiles != scene.tiles {
            self.tiles
                .ensure(device, byte_count(&scene.tiles)?.max(16))?;
            self.tiles.upload(queue, &scene.tiles);
        }
        if shared_input_changed {
            self.templates
                .ensure(device, byte_count(&scene.templates)?.max(16))?;
            self.variants
                .ensure(device, byte_count(&scene.variants)?.max(16))?;
            self.triangles.ensure(
                device,
                byte_count(&scene.triangles)?.max(size_of::<ScatterTriangle>() as u64),
            )?;
            self.templates.upload(queue, &scene.templates);
            self.variants.upload(queue, &scene.variants);
            self.triangles.upload(queue, &scene.triangles);
        }
        self.uniform.ensure(device, uniform_bytes.max(32))?;
        let mut command_bytes = vec![0u8; uniform_bytes as usize];
        for (chunk_index, chunk) in chunks.iter().enumerate() {
            for mode in [0u32, 1] {
                let at = (chunk_index as u64 * 2 + u64::from(mode)) * uniform_stride;
                let values = [
                    chunk.count,
                    first_object,
                    scene.tiles.len() as u32,
                    mode,
                    chunk.first_candidate,
                    u32::from(chunk.preserve_previous),
                    0,
                    0,
                ];
                for (offset, value) in values.iter().enumerate() {
                    let at = at as usize + offset * 4;
                    command_bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
                }
            }
        }
        if !dirty.is_empty() || !self.pending_settle.is_empty() {
            self.uniform.upload(queue, &command_bytes);
            let bind = self.binding_group(device, target);
            if !dirty.is_empty() {
                encoder.clear_buffer(&self.counters, 0, None);
            }
            let collect_telemetry =
                !dirty.is_empty() && !self.telemetry_armed && self.telemetry_rx.is_none();
            let stamp = if collect_telemetry {
                self.telemetry_query
                    .as_ref()
                    .map(|queries| wgpu::ComputePassTimestampWrites {
                        query_set: queries,
                        beginning_of_pass_write_index: Some(0),
                        end_of_pass_write_index: Some(1),
                    })
            } else {
                None
            };
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("GPU procedural scatter generate/settle dirty tiles"),
                timestamp_writes: stamp,
            });
            pass.set_pipeline(&self.pipeline);
            // Temporal settling touches previous dirty tile segments only.
            // Every dispatch obeys the device's workgroup dimension limit.
            for (chunk_index, chunk) in chunks.iter().enumerate() {
                if self.pending_settle.contains(&chunk.tile_index)
                    && !dirty.contains(&chunk.tile_index)
                {
                    let offset = (chunk_index as u64 * 2 + 1) * uniform_stride;
                    pass.set_bind_group(0, &bind, &[offset as u32]);
                    pass.dispatch_workgroups(chunk.count.div_ceil(SCATTER_WORKGROUP), 1, 1);
                }
            }
            for (chunk_index, chunk) in chunks.iter().enumerate() {
                if dirty.contains(&chunk.tile_index) {
                    let offset = chunk_index as u64 * 2 * uniform_stride;
                    pass.set_bind_group(0, &bind, &[offset as u32]);
                    pass.dispatch_workgroups(chunk.count.div_ceil(SCATTER_WORKGROUP), 1, 1);
                }
            }
            drop(pass);
            if collect_telemetry {
                encoder.copy_buffer_to_buffer(&self.counters, 0, &self.telemetry_staging, 0, 8);
                if let (Some(queries), Some(resolve)) = (
                    self.telemetry_query.as_ref(),
                    self.telemetry_resolve.as_ref(),
                ) {
                    encoder.resolve_query_set(queries, 0..2, resolve, 0);
                    encoder.copy_buffer_to_buffer(resolve, 0, &self.telemetry_staging, 8, 16);
                }
                self.telemetry_armed = true;
                self.last_active_instances = None;
                self.last_generation_gpu_ms = None;
            }
        }
        self.pending_settle = dirty.clone();
        self.last.clone_from(scene);
        self.last_base = first_object;
        self.last_target_capacity = target_capacity;
        self.last_scene_serial = scene_serial;
        self.total_generated = count;
        let resident = self.original_movement.capacity_bytes
            + self.tile_state.capacity_bytes
            + self.visibility_uniform.capacity_bytes
            + self.tiles.capacity_bytes
            + self.variants.capacity_bytes
            + self.triangles.capacity_bytes
            + self.templates.capacity_bytes
            + self.uniform.capacity_bytes
            + self.counters.size()
            + self.graph_spans.capacity_bytes
            + self.telemetry_staging.size()
            + self.telemetry_resolve.as_ref().map_or(0, Buffer::size)
            + self.default_surface_bytes();
        Ok(ScatterMetrics {
            scatter_tile_count: scene.tiles.len() as u32,
            scatter_generated_instances: count,
            scatter_cpu_update_ms: start.elapsed().as_secs_f32() * 1_000.0,
            scatter_gpu_resident_bytes: resident,
            scatter_cpu_instance_count: 0,
            scatter_dirty_tiles: dirty.len() as u32,
            scatter_regenerated_tiles: dirty.len() as u32,
            scatter_overflow_count: self.overflow_count,
            scatter_generation_dispatches: chunks
                .iter()
                .filter(|chunk| dirty.contains(&chunk.tile_index))
                .count() as u32,
            scatter_generation_gpu_ms: self.last_generation_gpu_ms,
            scatter_active_instances: self.last_active_instances,
        })
    }

    /// Runs every camera frame after GPU generation, but never maps candidate
    /// transforms or visibility to the CPU. Tile classification precedes
    /// per-candidate restoration/rejection; both write only camera visibility.
    /// Independent CSM/point-shadow culling reads canonical bounds and does
    /// not consume the movement marker.
    pub fn encode_camera_visibility(
        &mut self,
        device: &Device,
        queue: &Queue,
        target: &Buffer,
        view_proj: glam::Mat4,
        first_object: u32,
    ) -> Result<Option<wgpu::CommandBuffer>, String> {
        static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        // A/B switch for hardware parity and cost measurements. Default ON.
        if !*ENABLED.get_or_init(|| RuntimeKey::ScatterTileCull.enabled())
            || !self.last.has_camera_cullable_tiles()
            || self.total_generated == 0
        {
            return Ok(None);
        }
        let max_groups = device.limits().max_compute_workgroups_per_dimension;
        if max_groups == 0 {
            return Err("device has no compute workgroup capacity".into());
        }
        let tile_count =
            u32::try_from(self.last.tiles.len()).map_err(|_| "scatter tile count exceeds u32")?;
        self.tile_state
            .ensure(device, u64::from(tile_count).saturating_mul(4).max(4))?;
        self.visibility_uniform.ensure(device, 80)?;

        let mut words = [0u32; 20];
        for (index, value) in view_proj.to_cols_array().iter().enumerate() {
            words[index] = value.to_bits();
        }
        words[16..20].copy_from_slice(&[
            tile_count,
            self.total_generated,
            first_object,
            max_groups,
        ]);
        self.visibility_uniform.upload(queue, &words);

        let binding = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("GPU scatter camera visibility bindings"),
            layout: &self.visibility_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: target.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.tiles.buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.variants.buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: self.templates.buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: self.original_movement.buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: self.tile_state.buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: self.visibility_uniform.buffer.as_entire_binding(),
                },
            ],
        });
        let tile_groups = tile_count.div_ceil(SCATTER_WORKGROUP);
        let candidate_groups = self.total_generated.div_ceil(SCATTER_WORKGROUP);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("GPU Scatter camera visibility before culling"),
        });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("GPU Scatter tile camera classification"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.visibility_pipelines[0]);
            pass.set_bind_group(0, &binding, &[]);
            pass.dispatch_workgroups(
                tile_groups.min(max_groups),
                tile_groups.div_ceil(max_groups),
                1,
            );
        }
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("GPU Scatter per-instance camera visibility"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.visibility_pipelines[1]);
            pass.set_bind_group(0, &binding, &[]);
            pass.dispatch_workgroups(
                candidate_groups.min(max_groups),
                candidate_groups.div_ceil(max_groups),
                1,
            );
        }
        Ok(Some(encoder.finish()))
    }
}

/// Pack exactly one prototype per material/mesh variant. This is not a
/// per-blade CPU instance and is never rebuilt as the camera moves.
pub fn pack_object_template(
    instance: &crate::snapshot::InstanceSnapshot,
    meshes: &crate::mesh::MeshLibrary,
) -> ScatterTemplate {
    pack_planar_object_template(instance, meshes, 1)
}

pub fn pack_planar_object_template(
    instance: &crate::snapshot::InstanceSnapshot,
    meshes: &crate::mesh::MeshLibrary,
    planar_slot: u32,
) -> ScatterTemplate {
    let mut record = [0.0f32; (SCATTER_RECORD_BYTES / 4) as usize];
    crate::stage::write_instance_record(instance, meshes, 0, false, false, 0.0, false, &mut record);
    // GPU-only scatter is kept double-sided; it has no authored Object membership.
    record[crate::stage::PLANAR_SLOT_WORD] = planar_slot as f32;
    crate::stage::use_legacy_pbr_routing(instance, &mut record);
    record
}

/// Read-only snapshot attachment; stale copy-on-write instance vectors never
/// inherit procedural tile data from the original extraction.
pub fn attached_scene(snapshot: &crate::snapshot::RenderSnapshot) -> Option<&ScatterScene> {
    snapshot.foliage.procedural_scatter(&snapshot.instances)
}

pub fn total_instance_slots(snapshot: &crate::snapshot::RenderSnapshot) -> usize {
    snapshot.instances.len().saturating_add(
        attached_scene(snapshot).map_or(0, |scene| scene.candidate_count() as usize),
    )
}

/// Matches the WGSL hash exactly. The GPU never consumes per-instance random
/// values produced on the CPU; this function is a deterministic test oracle.
pub fn scatter_hash(tile_id: u64, seed: u32, local_id: u32) -> u32 {
    fn mix32(value: u32) -> u32 {
        let mut x = value ^ (value >> 16);
        x = x.wrapping_mul(0x7feb_352d);
        x ^= x >> 15;
        x = x.wrapping_mul(0x846c_a68b);
        x ^ (x >> 16)
    }
    mix32(tile_id as u32 ^ mix32((tile_id >> 32) as u32) ^ mix32(seed) ^ mix32(local_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tile_visibility_dispatch_only_for_conservatively_cullable_tiles() {
        let mut scene = ScatterScene {
            tiles: vec![ScatterTile {
                slots: [0, 64, 0, 1],
                ..Default::default()
            }],
            variants: vec![ScatterVariant::default()],
            ..Default::default()
        };
        assert!(scene.has_camera_cullable_tiles());

        scene.variants[0].indices[2] = 42; // Shader Graph uses separate lists.
        assert!(!scene.has_camera_cullable_tiles());
        scene.variants[0].indices[2] = 0;
        scene.tiles[0].density_wind[1] = 1.0; // Dynamic bounds: fail open.
        assert!(!scene.has_camera_cullable_tiles());
        scene.tiles[0].density_wind[1] = 0.0;
        scene.tiles[0].surface[0] = 2; // Mesh scatter: no proven tile AABB.
        assert!(!scene.has_camera_cullable_tiles());
        scene.tiles[0].surface[0] = 0;
        assert!(scene.has_camera_cullable_tiles());
        scene.tiles[0].slots[1] = 0;
        assert!(!scene.has_camera_cullable_tiles());
    }

    #[test]
    fn tile_record_layout_and_identity() {
        assert_eq!(size_of::<ScatterTile>(), 128);
        assert_eq!(size_of::<ScatterVariant>(), 32);
        assert_eq!(size_of::<ScatterTriangle>(), 48);
        assert_eq!(size_of::<ScatterTemplate>(), 336);
        assert_eq!(
            scatter_hash(0x1122_3344_5566_7788, 41, 5),
            scatter_hash(0x1122_3344_5566_7788, 41, 5)
        );
        assert_ne!(scatter_hash(42, 1337, 0), scatter_hash(42, 1337, 1));
        assert_ne!(scatter_hash(42, 1337, 0), scatter_hash(42, 1338, 0));
    }
    #[test]
    fn changing_one_shared_template_only_invalidates_its_tiles() {
        let tiles = vec![
            ScatterTile {
                slots: [0, 8, 0, 1],
                ..Default::default()
            },
            ScatterTile {
                slots: [8, 8, 1, 1],
                ..Default::default()
            },
        ];
        let variants = vec![
            ScatterVariant {
                indices: [0, 0, 0, 0],
                weights: [1.0, 0.0, 0.0, 0.0],
            },
            ScatterVariant {
                indices: [1, 1, 0, 0],
                weights: [1.0, 0.0, 0.0, 0.0],
            },
        ];
        let original = ScatterScene {
            tiles,
            variants,
            templates: vec![[0.0; 84], [1.0; 84]],
            ..Default::default()
        };
        let mut edited = original.clone();
        assert!(!edited.tile_sources_changed(&original, &original.tiles[0]));
        assert!(!edited.tile_sources_changed(&original, &original.tiles[1]));
        edited.templates[1][0] = 9.0;
        assert!(!edited.tile_sources_changed(&original, &original.tiles[0]));
        assert!(edited.tile_sources_changed(&original, &original.tiles[1]));
        edited = original.clone();
        edited.variants[0].indices[1] = 8;
        assert!(edited.tile_sources_changed(&original, &original.tiles[0]));
        assert!(!edited.tile_sources_changed(&original, &original.tiles[1]));
    }

    #[test]
    fn changing_one_mesh_surface_does_not_invalidate_other_tile() {
        let triangles = vec![
            ScatterTriangle {
                a: [0.0, 0.0, 0.0, 1.0],
                ..Default::default()
            },
            ScatterTriangle {
                a: [0.0, 0.0, 0.0, 2.0],
                ..Default::default()
            },
        ];
        let original = ScatterScene {
            tiles: vec![
                ScatterTile {
                    slots: [0, 1, 0, 1],
                    surface: [2, 0, 1, 0],
                    ..Default::default()
                },
                ScatterTile {
                    slots: [1, 1, 0, 1],
                    surface: [2, 1, 1, 0],
                    ..Default::default()
                },
            ],
            variants: vec![ScatterVariant {
                indices: [0, 0, 0, 0],
                weights: [1.0, 0.0, 0.0, 0.0],
            }],
            templates: vec![[0.0; 84]],
            triangles,
            ..Default::default()
        };
        let mut edited = original.clone();
        edited.triangles[1].b[0] = 5.0;
        assert!(!edited.tile_sources_changed(&original, &original.tiles[0]));
        assert!(edited.tile_sources_changed(&original, &original.tiles[1]));
    }

    #[test]
    fn hardware_dispatch_chunks_preserve_all_candidates_and_history_safety() {
        let scene = ScatterScene {
            tiles: vec![
                ScatterTile {
                    id_seed_version: [1, 0, 7, 1],
                    slots: [0, 205, 0, 1],
                    ..Default::default()
                },
                ScatterTile {
                    id_seed_version: [2, 0, 7, 1],
                    slots: [205, 0, 1, 1],
                    ..Default::default()
                },
                ScatterTile {
                    id_seed_version: [3, 0, 7, 1],
                    slots: [205, 65, 2, 1],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let empty = scatter_dispatch_chunks(&scene, &ScatterScene::default(), false, 64);
        assert_eq!(empty.len(), 6);
        assert_eq!(
            empty.iter().map(|chunk| chunk.count as u64).sum::<u64>(),
            270
        );
        assert_eq!(
            empty
                .iter()
                .map(|chunk| chunk.first_candidate)
                .collect::<Vec<_>>(),
            vec![0, 64, 128, 192, 205, 269]
        );
        assert!(empty
            .iter()
            .all(|chunk| !chunk.preserve_previous && chunk.count <= 64));
        let steady = scatter_dispatch_chunks(&scene, &scene, true, 64);
        assert!(steady.iter().all(|chunk| chunk.preserve_previous));
        let mut shifted = scene.clone();
        shifted.tiles[0].slots[0] = 9;
        let dirty = scatter_dispatch_chunks(&shifted, &scene, true, 64);
        assert!(!dirty[0].preserve_previous);
        assert!(dirty.last().unwrap().preserve_previous);
    }

    /// This test is intentionally opt-in: the normal frame path never maps
    /// GPU-generated objects, but validation can read them for A/B parity.
    #[test]
    #[ignore = "requires a physical GPU"]
    fn scatter_generation_physical_gpu() {
        use std::{
            sync::Arc,
            task::{Context, Poll, Wake, Waker},
        };
        use wgpu::{BufferUsages, MapMode, PollType};

        struct ThreadWake(std::thread::Thread);
        impl Wake for ThreadWake {
            fn wake(self: Arc<Self>) {
                self.0.unpark();
            }
            fn wake_by_ref(self: &Arc<Self>) {
                self.0.unpark();
            }
        }
        fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
            let waker = Waker::from(Arc::new(ThreadWake(std::thread::current())));
            let mut context = Context::from_waker(&waker);
            let mut future = std::pin::pin!(future);
            loop {
                match future.as_mut().poll(&mut context) {
                    Poll::Ready(value) => return value,
                    Poll::Pending => std::thread::park(),
                }
            }
        }

        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .expect("physical GPU adapter");
        assert_ne!(
            adapter.get_info().device_type,
            wgpu::DeviceType::Cpu,
            "hardware profiling must not silently use a software adapter",
        );
        let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features: wgpu::Features::empty(),
            required_limits: adapter.limits(),
            ..Default::default()
        }))
        .expect("physical GPU device");
        let validation_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let mut generator = GpuScatter::new(&device, &queue);
        let mut template = [0.0f32; 84];
        for start in [0, 16, 32] {
            for diag in [0, 5, 10, 15] {
                template[start + diag] = 1.0;
            }
        }
        template[59] = 1.0; // cast_shadows
        template[63] = 1.0; // local bound radius
        let mut tile = ScatterTile {
            id_seed_version: [17, 0, 1337, 1],
            slots: [0, 512, 0, 1],
            surface: [0, 0, 0, 0],
            origin_extent: [-20.0, -20.0, 40.0, 40.0],
            height_slope: [-100.0, 100.0, 1.0, 0.0],
            scale_yaw: [0.75, 1.25, 0.0, 6.2831855],
            density_wind: [1.0, 0.0, 0.0, 0.0],
            mask_uv: [0.0, 0.0, 1.0, 1.0],
        };
        let variant = ScatterVariant {
            indices: [0; 4],
            weights: [1.0, 0.0, 0.0, 0.0],
        };
        let mut previous_positions = Vec::<[f32; 3]>::new();
        for (index, density_factor) in [1u32, 4, 16].into_iter().enumerate() {
            let count = 512 * density_factor;
            tile.slots[1] = count;
            let scene = ScatterScene {
                tiles: vec![tile],
                variants: vec![variant],
                templates: vec![template],
                triangles: Vec::new(),
                ..Default::default()
            };
            let output_size = count as u64 * SCATTER_RECORD_BYTES;
            let target = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("GPU scatter hardware A/B target"),
                size: output_size,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });
            let staging = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("GPU scatter hardware-only readback"),
                size: output_size,
                usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut encoder = device.create_command_encoder(&Default::default());
            let metrics = generator
                .encode(
                    &device,
                    &queue,
                    &mut encoder,
                    &target,
                    count as u64,
                    0,
                    12,
                    &scene,
                )
                .expect("valid GPU scatter generation");
            assert_eq!(metrics.scatter_cpu_instance_count, 0);
            assert_eq!(metrics.scatter_generated_instances, count);
            assert_eq!(metrics.scatter_overflow_count, 0);
            encoder.copy_buffer_to_buffer(&target, 0, &staging, 0, output_size);
            queue.submit([encoder.finish()]);
            let slice = staging.slice(..);
            let (tx, rx) = std::sync::mpsc::channel();
            slice.map_async(MapMode::Read, move |result| tx.send(result).unwrap());
            device.poll(PollType::wait_indefinitely()).unwrap();
            rx.recv().unwrap().unwrap();
            let mapped = slice.get_mapped_range().unwrap();
            let mut positions = Vec::new();
            let mut nonzero_positions = 0usize;
            for candidate in 0..count as usize {
                let base = candidate * SCATTER_RECORD_BYTES as usize;
                let read_f32 = |word: usize| {
                    let at = base + word * 4;
                    f32::from_ne_bytes(mapped[at..at + 4].try_into().unwrap())
                };
                let pos = [read_f32(12), read_f32(13), read_f32(14)];
                assert!(
                    pos[0].is_finite()
                        && pos[0] >= -20.0
                        && pos[0] <= 20.0
                        && pos[2].is_finite()
                        && pos[2] >= -20.0
                        && pos[2] <= 20.0,
                    "invalid candidate {candidate} at density x{density_factor}: {pos:?}"
                );
                if pos[0].abs() + pos[2].abs() > 0.0001 {
                    nonzero_positions += 1;
                }
                if candidate < 512 {
                    positions.push(pos);
                    if index > 0 {
                        assert_eq!(
                            pos, previous_positions[candidate],
                            "adding candidates must preserve virtual instance identity"
                        );
                    }
                }
            }
            assert!(
                nonzero_positions > count as usize / 2,
                "GPU did not generate candidate transforms; do not accept zero-initialized memory",
            );
            previous_positions = positions;
            drop(mapped);
            staging.unmap();
            let mut encoder = device.create_command_encoder(&Default::default());
            let stationary = generator
                .encode(
                    &device,
                    &queue,
                    &mut encoder,
                    &target,
                    count as u64,
                    0,
                    12,
                    &scene,
                )
                .expect("stationary scene");
            assert_eq!(stationary.scatter_dirty_tiles, 0);
            assert_eq!(stationary.scatter_generation_dispatches, 0);
            queue.submit([encoder.finish()]);

            // Hardware test the *actual* GPU classification -> candidate
            // flag path, including camera teleport and flag restoration.
            for (camera, expected) in [
                (
                    glam::Mat4::from_translation(glam::Vec3::new(1000.0, 0.0, 0.0)),
                    -1.0f32,
                ),
                (glam::Mat4::IDENTITY, 0.0f32),
            ] {
                let visibility = generator
                    .encode_camera_visibility(&device, &queue, &target, camera, 0)
                    .expect("GPU camera tile visibility")
                    .expect("plain PBR tile must be eligible for GPU classification");
                let mut copy = device.create_command_encoder(&Default::default());
                copy.copy_buffer_to_buffer(&target, 0, &staging, 0, output_size);
                queue.submit([visibility, copy.finish()]);
                let slice = staging.slice(..);
                let (tx, rx) = std::sync::mpsc::channel();
                slice.map_async(MapMode::Read, move |result| tx.send(result).unwrap());
                device.poll(PollType::wait_indefinitely()).unwrap();
                rx.recv().unwrap().unwrap();
                let mapped = slice.get_mapped_range().unwrap();
                for candidate in [0usize, count as usize / 2, count as usize - 1] {
                    let at = candidate * SCATTER_RECORD_BYTES as usize + 76 * 4;
                    let movement = f32::from_ne_bytes(mapped[at..at + 4].try_into().unwrap());
                    assert_eq!(
                        movement, expected,
                        "GPU tile visibility camera state must be conservative and reversible"
                    );
                }
                drop(mapped);
                staging.unmap();
            }
            println!(
                "scatter hardware density x{}: candidates={}, dirty={}, gpu_bytes={}",
                density_factor,
                count,
                metrics.scatter_dirty_tiles,
                metrics.scatter_gpu_resident_bytes + output_size,
            );
        }
        device.poll(PollType::wait_indefinitely()).unwrap();
        let gpu_error = block_on(validation_scope.pop());
        assert!(
            gpu_error.is_none(),
            "GPU scatter dispatch must not trigger wgpu validation errors: {gpu_error:?}",
        );
    }

    #[test]
    fn wgsl_parses_and_validates() {
        let source = crate::resources::resolve_imports(include_str!(
            "../../../shaders/scatter_generate.wgsl"
        ));
        let module = naga::front::wgsl::parse_str(&source).expect("scatter shader syntax");
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .expect("scatter shader Naga validation");
    }
}
