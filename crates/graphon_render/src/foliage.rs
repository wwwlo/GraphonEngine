//! GPU-resident foliage topology. Instance rows reference the canonical
//! Object storage slot, so transforms/material records are not duplicated.
//! Region -> parent -> leaf -> instance ranges are contiguous and independent
//! of the camera. The GPU traversal consumes these tables directly.

#[path = "foliage_shadow.rs"]
mod shadow;

use std::{
    mem::size_of,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

/// GPU leaf-density LOD: conservative pixel radius, deterministic stochastic
/// retention, and a per-leaf temporal hysteresis/slew. Mesh LOD selection is
/// already implemented in the shared GPU culling pass, so this only controls
/// the density of tiny distant instances in the *main camera*.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FoliageDensitySettings {
    pub screen_height: f32,
    pub start_radius_px: f32,
    pub min_density: f32,
    pub slew_per_frame: f32,
}

impl FoliageDensitySettings {
    pub(crate) fn from_env(screen_height: u32) -> Self {
        fn bounded_env(name: &str, fallback: f32, min: f32, max: f32) -> f32 {
            std::env::var(name)
                .ok()
                .and_then(|value| value.parse::<f32>().ok())
                .filter(|value| value.is_finite())
                .map_or(fallback, |value| value.clamp(min, max))
        }
        let enabled = std::env::var("GRAPHON_FOLIAGE_DENSITY_LOD").as_deref() != Ok("0");
        Self {
            screen_height: screen_height.max(1) as f32,
            start_radius_px: bounded_env("GRAPHON_FOLIAGE_DENSITY_START_PX", 4.0, 0.5, 64.0),
            min_density: if enabled {
                bounded_env("GRAPHON_FOLIAGE_DENSITY_MIN", 0.25, 0.125, 1.0)
            } else {
                1.0
            },
            slew_per_frame: bounded_env("GRAPHON_FOLIAGE_DENSITY_SLEW", 0.08, 0.005, 0.5),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FoliageInstance {
    pub object_slot: u32,
    pub species: u32,
    pub stable_id: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FoliageSpecies {
    /// Mesh ID, flags (transparent, cast shadows), representative object
    /// slot (u32::MAX when unused), reserved.
    pub mesh_flags_slot: [u32; 4],
    pub material_shader: [u32; 4],
    pub params_statics: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FoliageCluster {
    pub sphere: [f32; 4],
    pub aabb_min: [f32; 4],
    pub aabb_max: [f32; 4],
    /// Local integer cell and stable page in that cell.
    pub cell_page: [i32; 4],
    /// Owning entity and layer, each split into low/high u32 words.
    pub owner_layer: [u32; 4],
    /// Start/count in the next table, followed by two reserved words.
    pub children: [u32; 4],
}

#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FoliageRegion(pub FoliageCluster);

#[derive(Debug, Default)]
pub struct FoliageTables {
    pub instances: Vec<FoliageInstance>,
    pub species: Vec<FoliageSpecies>,
    pub leaves: Vec<FoliageCluster>,
    pub parents: Vec<FoliageCluster>,
    pub regions: Vec<FoliageRegion>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FoliageCounts {
    pub instances: u32,
    pub species: u32,
    pub leaves: u32,
    pub parents: u32,
    pub regions: u32,
}

impl FoliageTables {
    pub fn counts(&self) -> FoliageCounts {
        let count = |n: usize| u32::try_from(n).expect("foliage table exceeds u32 index range");
        FoliageCounts {
            instances: count(self.instances.len()),
            species: count(self.species.len()),
            leaves: count(self.leaves.len()),
            parents: count(self.parents.len()),
            regions: count(self.regions.len()),
        }
    }

    pub fn cpu_bytes(&self) -> u64 {
        (self.instances.capacity() * size_of::<FoliageInstance>()
            + self.species.capacity() * size_of::<FoliageSpecies>()
            + self.leaves.capacity() * size_of::<FoliageCluster>()
            + self.parents.capacity() * size_of::<FoliageCluster>()
            + self.regions.capacity() * size_of::<FoliageRegion>()) as u64
    }

    pub fn is_empty(&self) -> bool {
        self.instances.is_empty()
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct FoliageUploadStats {
    pub counts: FoliageCounts,
    pub uploaded_bytes: u64,
    pub upload_ranges: u32,
    pub resident_bytes: u64,
    pub supported: bool,
    pub gpu_cull_dispatches: u32,
    pub gpu_cull_input_bytes: u64,
}

// SAFETY: implementations below have C/transparent layout, 4-byte alignment,
// only initialized 32-bit words, and no internal or trailing padding.
unsafe trait FoliageRecord: Copy {}
unsafe impl FoliageRecord for FoliageInstance {}
unsafe impl FoliageRecord for FoliageSpecies {}
unsafe impl FoliageRecord for FoliageCluster {}
unsafe impl FoliageRecord for FoliageRegion {}

fn bytes<T: FoliageRecord>(records: &[T]) -> &[u8] {
    // SAFETY: FoliageRecord guarantees every byte is initialized.
    unsafe { std::slice::from_raw_parts(records.as_ptr().cast(), std::mem::size_of_val(records)) }
}

struct ResidentTable {
    buffer: wgpu::Buffer,
    capacity: u64,
    stride: u64,
    label: &'static str,
}

impl ResidentTable {
    fn new<T: FoliageRecord>(device: &wgpu::Device, label: &'static str) -> Self {
        let stride = size_of::<T>() as u64;
        Self {
            buffer: Self::allocate(device, label, stride),
            capacity: 1,
            stride,
            label,
        }
    }

    fn allocate(device: &wgpu::Device, label: &str, size: u64) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        })
    }

    fn limit(&self, device: &wgpu::Device) -> u64 {
        let limits = device.limits();
        limits
            .max_buffer_size
            .min(u64::from(limits.max_storage_buffer_binding_size))
            / self.stride
    }

    fn fits(&self, device: &wgpu::Device, count: usize) -> bool {
        count as u64 <= self.limit(device)
    }

    fn sync<T: FoliageRecord>(
        &mut self,
        device: &wgpu::Device,
        old: &[T],
        new: &[T],
        stats: &mut FoliageUploadStats,
        upload: &mut impl FnMut(&wgpu::Buffer, u64, &[u8]),
    ) {
        debug_assert_eq!(self.stride, size_of::<T>() as u64);
        let count = new.len() as u64;
        let grew = count > self.capacity;
        if grew {
            self.capacity = count.next_power_of_two().min(self.limit(device));
            self.buffer = Self::allocate(device, self.label, self.capacity * self.stride);
        }
        let ranges = dirty_ranges(if grew { &[] } else { old }, new);
        for range in ranges {
            let payload = bytes(&new[range.clone()]);
            upload(&self.buffer, range.start as u64 * self.stride, payload);
            stats.uploaded_bytes += payload.len() as u64;
            stats.upload_ranges += 1;
        }
    }

    fn resident_bytes(&self) -> u64 {
        self.capacity * self.stride
    }
}

fn dirty_ranges<T: FoliageRecord>(old: &[T], new: &[T]) -> Vec<std::ops::Range<usize>> {
    const PAGE: usize = 64;
    const MAX_RANGES: usize = 128;
    let mut ranges: Vec<std::ops::Range<usize>> = Vec::new();
    if new.is_empty() {
        return ranges;
    }
    if old.is_empty() {
        return vec![0..new.len()];
    }
    for start in (0..new.len()).step_by(PAGE) {
        let end = (start + PAGE).min(new.len());
        let range = start..end;
        if old
            .get(range.clone())
            .is_some_and(|old| bytes(old) == bytes(&new[range]))
        {
            continue;
        }
        if let Some(last) = ranges.last_mut().filter(|last| last.end == start) {
            last.end = end;
        } else {
            ranges.push(start..end);
            if ranges.len() > MAX_RANGES {
                return vec![0..new.len()];
            }
        }
    }
    ranges
}

/// This pipeline only touches camera visibility. It does not own drawing:
/// existing cs_cull_early/late perform GPU compaction and indirect args.
/// A separate restore table keeps temporal movement bits untouched by
/// rejected/visible transitions from camera movement.
struct FoliageCullCompute {
    pipelines: [wgpu::ComputePipeline; 4],
    layout: wgpu::BindGroupLayout,
    binding: Option<wgpu::BindGroup>,
    status: wgpu::Buffer,
    status_capacity: u64,
    restore: wgpu::Buffer,
    restore_capacity: u64,
    uniforms: wgpu::Buffer,
    enabled: bool,
    reset_density: AtomicBool,
    /// CPU mirror of the immutable two-word eligibility/restore table.
    /// GPU writes never target this table, only canonical Object records.
    restore_mirror: Vec<u32>,
    uniform_mirror: Option<[u32; 28]>,
}

impl FoliageCullCompute {
    fn new(device: &wgpu::Device) -> Option<Self> {
        // Seven storage bindings: canonical Object, 4 topology tables,
        // inherited states, and a per-slot restore/eligibility table.
        if device.limits().max_storage_buffers_per_shader_stage < 7 {
            return None;
        }
        let storage = |binding: u32, read_only: bool| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only },
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(match binding {
                    0 => crate::resources::INSTANCE_RECORD_SIZE,
                    1 | 2 | 3 => size_of::<FoliageCluster>() as u64,
                    4 => size_of::<FoliageInstance>() as u64,
                    _ => 4,
                }),
            },
            count: None,
        };
        let mut entries: Vec<_> = (0..7).map(|i| storage(i, i != 0 && i != 5)).collect();
        entries.push(wgpu::BindGroupLayoutEntry {
            binding: 7,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: wgpu::BufferSize::new(112),
            },
            count: None,
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("foliage cluster compute layout"),
            entries: &entries,
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("foliage cluster pipeline layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("foliage cluster shader"),
            source: wgpu::ShaderSource::Wgsl(
                include_str!("../../../shaders/foliage_cull.wgsl").into(),
            ),
        });
        let pipelines = [
            "cull_regions",
            "cull_parents",
            "cull_leaves",
            "cull_instances",
        ]
        .map(|entry| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                module: &module,
                entry_point: Some(entry),
                compilation_options: Default::default(),
                cache: None,
            })
        });
        let buffer = |label, size, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        Some(Self {
            pipelines,
            layout,
            binding: None,
            status: buffer(
                "foliage inherited status",
                4,
                wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_DST
                    | wgpu::BufferUsages::COPY_SRC,
            ),
            status_capacity: 1,
            restore: buffer(
                "foliage restore and eligibility",
                8,
                wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            ),
            restore_capacity: 1,
            uniforms: buffer(
                "foliage view projection and counts",
                112,
                wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            ),
            enabled: false,
            reset_density: AtomicBool::new(true),
            restore_mirror: Vec::new(),
            uniform_mirror: None,
        })
    }

    fn invalidate_bindings(&mut self) {
        self.binding = None;
        self.restore_mirror.clear();
        self.uniform_mirror = None;
        self.reset_density.store(true, Ordering::Release);
    }

    fn prepare(
        &mut self,
        device: &wgpu::Device,
        canonical_instances: &wgpu::Buffer,
        tables: (
            &ResidentTable,
            &ResidentTable,
            &ResidentTable,
            &ResidentTable,
        ),
        counts: FoliageCounts,
        vp: glam::Mat4,
        packed_records: &[f32],
        stride: usize,
        eligible: &[bool],
        changed_indices: Option<&[usize]>,
        density: FoliageDensitySettings,
        upload: &mut impl FnMut(&wgpu::Buffer, u64, &[u8]),
    ) -> u64 {
        self.enabled = false;
        let object_count = eligible.len();
        if counts.instances == 0
            || object_count == 0
            || stride <= 76
            || packed_records.len() != object_count * stride
        {
            return 0;
        }
        let inherited =
            u64::from(counts.parents) + u64::from(counts.leaves) + u64::from(counts.instances);
        let states_needed = inherited + u64::from(counts.leaves);
        let restore_needed = object_count as u64;
        let max = u64::from(device.limits().max_storage_buffer_binding_size)
            .min(device.limits().max_buffer_size);
        if states_needed * 4 > max
            || restore_needed * 8 > max
            || counts.instances.div_ceil(64) > device.limits().max_compute_workgroups_per_dimension
        {
            return 0;
        }
        if states_needed > self.status_capacity {
            self.status_capacity = states_needed.next_power_of_two().min(max / 4);
            self.status = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("foliage inherited status"),
                size: self.status_capacity * 4,
                usage: wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_DST
                    | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            });
            self.invalidate_bindings();
        }
        if restore_needed > self.restore_capacity {
            self.restore_capacity = restore_needed.next_power_of_two().min(max / 8);
            self.restore = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("foliage restore and eligibility"),
                size: self.restore_capacity * 8,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.invalidate_bindings();
        }
        let mut uploaded = 0u64;
        if self.restore_mirror.len() == object_count * 2 {
            if let Some(changed) = changed_indices {
                // A small scene mutation updates only touched Object slots.
                // Coalesce consecutive 8-byte restore entries; many scattered
                // changes are cheaper as one full buffer write.
                let mut modified = Vec::with_capacity(changed.len());
                for &index in changed {
                    if index >= object_count {
                        continue;
                    }
                    let word = index * 2;
                    let pair = [
                        u32::from(eligible[index]),
                        packed_records[index * stride + 76].to_bits(),
                    ];
                    if self.restore_mirror[word..word + 2] != pair {
                        self.restore_mirror[word..word + 2].copy_from_slice(&pair);
                        modified.push(index);
                    }
                }
                modified.sort_unstable();
                modified.dedup();
                if modified.len() > 128 {
                    let data = bytes(&self.restore_mirror);
                    upload(&self.restore, 0, data);
                    uploaded += data.len() as u64;
                } else {
                    let mut start = 0;
                    while start < modified.len() {
                        let mut end = start + 1;
                        while end < modified.len() && modified[end] == modified[end - 1] + 1 {
                            end += 1;
                        }
                        let range = modified[start] * 2..(modified[end - 1] + 1) * 2;
                        let data = bytes(&self.restore_mirror[range.clone()]);
                        upload(&self.restore, (range.start * 4) as u64, data);
                        uploaded += data.len() as u64;
                        start = end;
                    }
                }
            } else {
                // The fallback writer has no authoritative index journal.
                // Compare compact 8-byte records, not 336-byte Object records.
                let mut words = Vec::with_capacity(object_count * 2);
                for (i, &can_cull) in eligible.iter().enumerate() {
                    words.push(u32::from(can_cull));
                    words.push(packed_records[i * stride + 76].to_bits());
                }
                for range in dirty_ranges(&self.restore_mirror, &words) {
                    let data = bytes(&words[range.clone()]);
                    upload(&self.restore, (range.start * 4) as u64, data);
                    uploaded += data.len() as u64;
                }
                self.restore_mirror = words;
            }
        } else {
            // New GPU buffer or a different scene size: initialize all slots
            // before GPU culling can consume any of them.
            self.restore_mirror.clear();
            self.restore_mirror.reserve(object_count * 2);
            for (i, &can_cull) in eligible.iter().enumerate() {
                self.restore_mirror.push(u32::from(can_cull));
                self.restore_mirror
                    .push(packed_records[i * stride + 76].to_bits());
            }
            let data = bytes(&self.restore_mirror);
            upload(&self.restore, 0, data);
            uploaded += data.len() as u64;
        }
        let mut uniform = [0u32; 28];
        for (i, v) in vp.to_cols_array().into_iter().enumerate() {
            uniform[i] = v.to_bits();
        }
        uniform[16..20].copy_from_slice(&[
            counts.regions,
            counts.parents,
            counts.leaves,
            counts.instances,
        ]);
        uniform[20..24].copy_from_slice(&[
            0,
            counts.parents,
            counts.parents + counts.leaves,
            u32::try_from(inherited).expect("foliage state offset exceeds u32"),
        ]);
        uniform[24..28].copy_from_slice(&[
            density.screen_height.to_bits(),
            density.start_radius_px.to_bits(),
            density.min_density.to_bits(),
            density.slew_per_frame.to_bits(),
        ]);
        if self.uniform_mirror != Some(uniform) {
            let data = bytes(&uniform);
            upload(&self.uniforms, 0, data);
            uploaded += data.len() as u64;
            self.uniform_mirror = Some(uniform);
        }
        // Bind groups reference permanent buffers; reuse them until the
        // canonical instances buffer or a resident topology table is replaced.
        if self.binding.is_none() {
            let (regions, parents, leaves, foliage) = tables;
            let buffers = [
                canonical_instances,
                &regions.buffer,
                &parents.buffer,
                &leaves.buffer,
                &foliage.buffer,
                &self.status,
                &self.restore,
                &self.uniforms,
            ];
            let entries: Vec<_> = buffers
                .iter()
                .enumerate()
                .map(|(i, buffer)| wgpu::BindGroupEntry {
                    binding: i as u32,
                    resource: buffer.as_entire_binding(),
                })
                .collect();
            self.binding = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("foliage cluster compute group"),
                layout: &self.layout,
                entries: &entries,
            }));
        }
        self.enabled = true;
        uploaded
    }

    fn encode(&self, encoder: &mut wgpu::CommandEncoder, counts: FoliageCounts) {
        let Some(binding) = self.binding.as_ref().filter(|_| self.enabled) else {
            return;
        };
        if self.reset_density.swap(false, Ordering::AcqRel) && counts.leaves > 0 {
            let at = (u64::from(counts.parents)
                + u64::from(counts.leaves)
                + u64::from(counts.instances))
                * 4;
            encoder.clear_buffer(&self.status, at, Some(u64::from(counts.leaves) * 4));
        }
        for (pipeline, count) in self.pipelines.iter().zip([
            counts.regions,
            counts.parents,
            counts.leaves,
            counts.instances,
        ]) {
            if count == 0 {
                continue;
            }
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("GPU foliage hierarchy classification"),
                timestamp_writes: None,
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, binding, &[]);
            pass.dispatch_workgroups(count.div_ceil(64), 1, 1);
        }
    }
}

unsafe impl FoliageRecord for u32 {}
/// Storage owns one reusable GPU buffer per table. CPU table identity avoids
/// even comparing records on camera-only frames. GPU records are read-only
/// inputs; traversal output must use a separate buffer.
pub struct FoliageGpuStorage {
    instances: ResidentTable,
    species: ResidentTable,
    leaves: ResidentTable,
    parents: ResidentTable,
    regions: ResidentTable,
    previous: Option<Arc<FoliageTables>>,
    counts: FoliageCounts,
    cull: Option<FoliageCullCompute>,
    shadow: Option<shadow::ShadowCull>,
    shadow_static: Vec<u32>,
}

pub struct FoliageGpuBuffers<'a> {
    pub instances: &'a wgpu::Buffer,
    pub species: &'a wgpu::Buffer,
    pub leaves: &'a wgpu::Buffer,
    pub parents: &'a wgpu::Buffer,
    pub regions: &'a wgpu::Buffer,
    pub counts: FoliageCounts,
}

impl FoliageGpuStorage {
    pub fn new(device: &wgpu::Device) -> Self {
        Self {
            instances: ResidentTable::new::<FoliageInstance>(device, "foliage instances"),
            species: ResidentTable::new::<FoliageSpecies>(device, "foliage species"),
            leaves: ResidentTable::new::<FoliageCluster>(device, "foliage leaves"),
            parents: ResidentTable::new::<FoliageCluster>(device, "foliage parents"),
            regions: ResidentTable::new::<FoliageRegion>(device, "foliage regions"),
            previous: None,
            counts: Default::default(),
            cull: FoliageCullCompute::new(device),
            shadow: None,
            shadow_static: Vec::new(),
        }
    }

    /// The main shadow pipeline owns an extra, permanently bound hierarchy
    /// mask group. Ordinary GPU-culling tests can still use new().
    pub(crate) fn new_with_shadow(
        device: &wgpu::Device,
        main_pipeline: &wgpu::ComputePipeline,
    ) -> Self {
        let mut result = Self::new(device);
        result.shadow = Some(shadow::ShadowCull::new(device, main_pipeline));
        result
    }

    /// Independently of camera culling, remember the static/deformation
    /// safety decision for each canonical Object slot. Only safe foliage
    /// receives cluster shadow masks; every other object fails open.
    pub(crate) fn set_shadow_static(&mut self, flags: &[bool]) {
        self.shadow_static.clear();
        self.shadow_static
            .reserve(flags.len().saturating_sub(self.shadow_static.capacity()));
        self.shadow_static
            .extend(flags.iter().map(|&flag| u32::from(flag)));
    }

    pub(crate) fn prepare_gpu_shadow(
        &mut self,
        device: &wgpu::Device,
        main_pipeline: &wgpu::ComputePipeline,
        shadow_planes: &wgpu::Buffer,
        object_count: usize,
        volumes: u32,
        mut upload: impl FnMut(&wgpu::Buffer, u64, &[u8]),
    ) -> bool {
        let Some(shadow) = &mut self.shadow else {
            return false;
        };
        // Small populations are cheaper with the existing per-object
        // shadow cull. Allow explicit ON to benchmark larger workloads.
        if !shadow::should_run_shadow_hierarchy(self.counts.instances) {
            shadow.disable();
            return false;
        }
        shadow.prepare(
            device,
            main_pipeline,
            shadow_planes,
            (&self.regions, &self.parents, &self.leaves, &self.instances),
            self.counts,
            object_count,
            volumes,
            &self.shadow_static,
            &mut upload,
        )
    }

    pub(crate) fn encode_shadow(&self, encoder: &mut wgpu::CommandEncoder, object_count: u32) {
        if let Some(shadow) = &self.shadow {
            shadow.encode(encoder, self.counts, object_count);
        }
    }

    pub(crate) fn shadow_main_group(&self) -> &wgpu::BindGroup {
        self.shadow
            .as_ref()
            .expect("shadow pipeline bound at renderer initialization")
            .main_group()
    }

    /// Restore inputs are generated from the current CPU record stream,
    /// but all geometric rejection and inherited visibility stays GPU-side.
    pub(crate) fn prepare_gpu_cull(
        &mut self,
        device: &wgpu::Device,
        canonical_instances: &wgpu::Buffer,
        view_proj: glam::Mat4,
        packed: &[f32],
        stride: usize,
        eligible: &[bool],
        changed_indices: Option<&[usize]>,
        density: FoliageDensitySettings,
        mut upload: impl FnMut(&wgpu::Buffer, u64, &[u8]),
    ) -> u64 {
        if let Some(cull) = &mut self.cull {
            cull.prepare(
                device,
                canonical_instances,
                (&self.regions, &self.parents, &self.leaves, &self.instances),
                self.counts,
                view_proj,
                packed,
                stride,
                eligible,
                changed_indices,
                density,
                &mut upload,
            )
        } else {
            0
        }
    }

    pub(crate) fn disable_gpu_cull(&mut self) {
        if let Some(cull) = &mut self.cull {
            cull.enabled = false;
            cull.invalidate_bindings();
        }
    }

    pub(crate) fn invalidate_gpu_cull_bindings(&mut self) {
        if let Some(cull) = &mut self.cull {
            cull.invalidate_bindings();
        }
    }

    pub(crate) fn encode(&self, encoder: &mut wgpu::CommandEncoder) {
        if let Some(cull) = &self.cull {
            cull.encode(encoder, self.counts);
        }
    }

    pub(crate) fn gpu_cull_is_ready(&self) -> bool {
        self.cull
            .as_ref()
            .is_some_and(|cull| cull.enabled && cull.binding.is_some())
    }
    pub(crate) fn supports_gpu_cull(&self) -> bool {
        self.cull.is_some() && self.counts.instances != 0
    }
    pub fn buffers(&self) -> FoliageGpuBuffers<'_> {
        FoliageGpuBuffers {
            instances: &self.instances.buffer,
            species: &self.species.buffer,
            leaves: &self.leaves.buffer,
            parents: &self.parents.buffer,
            regions: &self.regions.buffer,
            counts: self.counts,
        }
    }

    pub fn resident_bytes(&self) -> u64 {
        self.instances.resident_bytes()
            + self.species.resident_bytes()
            + self.leaves.resident_bytes()
            + self.parents.resident_bytes()
            + self.regions.resident_bytes()
            + self
                .cull
                .as_ref()
                .map_or(0, |c| c.status_capacity * 4 + c.restore_capacity * 8 + 112)
            + self
                .shadow
                .as_ref()
                .map_or(0, shadow::ShadowCull::resident_bytes)
    }

    pub(crate) fn sync(
        &mut self,
        device: &wgpu::Device,
        tables: Option<&Arc<FoliageTables>>,
        mut upload: impl FnMut(&wgpu::Buffer, u64, &[u8]),
    ) -> FoliageUploadStats {
        let mut stats = FoliageUploadStats {
            resident_bytes: self.resident_bytes(),
            supported: true,
            ..Default::default()
        };
        let Some(tables) = tables.filter(|tables| !tables.is_empty()) else {
            if let Some(cull) = &mut self.cull {
                cull.enabled = false;
                cull.invalidate_bindings();
            }
            self.previous = None;
            self.counts = Default::default();
            return stats;
        };
        if !self.instances.fits(device, tables.instances.len())
            || !self.species.fits(device, tables.species.len())
            || !self.leaves.fits(device, tables.leaves.len())
            || !self.parents.fits(device, tables.parents.len())
            || !self.regions.fits(device, tables.regions.len())
        {
            if let Some(cull) = &mut self.cull {
                cull.enabled = false;
                cull.invalidate_bindings();
            }
            self.previous = None;
            self.counts = Default::default();
            stats.supported = false;
            return stats;
        }
        if self
            .previous
            .as_ref()
            .is_some_and(|old| Arc::ptr_eq(old, tables))
        {
            stats.counts = self.counts;
            return stats;
        }
        // A structural/topology mutation can replace the GPU buffers and
        // reorder leaves. Invalidate the bind group and restore mirror.
        if let Some(cull) = &mut self.cull {
            cull.invalidate_bindings();
        }
        let old = self.previous.as_deref();
        self.instances.sync(
            device,
            old.map_or(&[], |old| old.instances.as_slice()),
            &tables.instances,
            &mut stats,
            &mut upload,
        );
        self.species.sync(
            device,
            old.map_or(&[], |old| old.species.as_slice()),
            &tables.species,
            &mut stats,
            &mut upload,
        );
        self.leaves.sync(
            device,
            old.map_or(&[], |old| old.leaves.as_slice()),
            &tables.leaves,
            &mut stats,
            &mut upload,
        );
        self.parents.sync(
            device,
            old.map_or(&[], |old| old.parents.as_slice()),
            &tables.parents,
            &mut stats,
            &mut upload,
        );
        self.regions.sync(
            device,
            old.map_or(&[], |old| old.regions.as_slice()),
            &tables.regions,
            &mut stats,
            &mut upload,
        );
        self.counts = tables.counts();
        self.previous = Some(Arc::clone(tables));
        stats.counts = self.counts;
        stats.resident_bytes = self.resident_bytes();
        stats
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foliage_gpu_layout_and_partial_updates() {
        assert_eq!(size_of::<FoliageInstance>(), 16);
        assert_eq!(size_of::<FoliageSpecies>(), 48);
        assert_eq!(size_of::<FoliageCluster>(), 96);
        assert_eq!(size_of::<FoliageRegion>(), 96);
        let old = vec![FoliageInstance::default(); 300];
        let mut new = old.clone();
        assert!(dirty_ranges(&old, &new).is_empty());
        new[128].stable_id = [7, 9];
        assert_eq!(dirty_ranges(&old, &new), vec![128..192]);
        new.truncate(128);
        assert!(dirty_ranges(&old, &new).is_empty());
    }
    // Direct physical-GPU regression. Explicitly run with:
    // cargo test -p graphon_render foliage_gpu_hierarchy_device -- --ignored
    #[test]
    #[ignore = "requires a GPU device"]
    fn foliage_gpu_hierarchy_device() {
        use wgpu::{BufferUsages, MapMode, PollType};

        struct ThreadWake(std::thread::Thread);
        impl std::task::Wake for ThreadWake {
            fn wake(self: Arc<Self>) {
                self.0.unpark();
            }
            fn wake_by_ref(self: &Arc<Self>) {
                self.0.unpark();
            }
        }
        fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
            let waker = std::task::Waker::from(Arc::new(ThreadWake(std::thread::current())));
            let mut context = std::task::Context::from_waker(&waker);
            let mut future = std::pin::pin!(future);
            loop {
                match future.as_mut().poll(&mut context) {
                    std::task::Poll::Ready(result) => return result,
                    std::task::Poll::Pending => std::thread::park(),
                }
            }
        }
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .expect("physical GPU adapter");
        let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_features: wgpu::Features::empty(),
            required_limits: adapter.limits(),
            ..Default::default()
        }))
        .expect("physical GPU device");
        assert!(device.limits().max_storage_buffers_per_shader_stage >= 7);
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let mut gpu = FoliageGpuStorage::new(&device);
        let cluster = |center: f32, start: u32| FoliageCluster {
            sphere: [center, 0.0, -5.0, 1.0],
            aabb_min: [center - 1.0, -1.0, -6.0, 0.0],
            aabb_max: [center + 1.0, 1.0, -4.0, 0.0],
            cell_page: [start as i32, 0, -1, 0],
            owner_layer: [7, 0, 0, 0],
            children: [start, 1, 0, 0],
        };
        let tables = Arc::new(FoliageTables {
            instances: (0..2)
                .map(|i| FoliageInstance {
                    object_slot: i,
                    species: 0,
                    stable_id: [i + 1, 0],
                })
                .collect(),
            species: vec![FoliageSpecies::default()],
            leaves: vec![cluster(0.0, 0), cluster(30.0, 1)],
            parents: vec![cluster(0.0, 0), cluster(30.0, 1)],
            regions: vec![
                FoliageRegion(cluster(0.0, 0)),
                FoliageRegion(cluster(30.0, 1)),
            ],
        });
        let initial = gpu.sync(&device, Some(&tables), |buffer, offset, data| {
            queue.write_buffer(buffer, offset, data);
        });
        assert!(initial.supported && initial.counts.instances == 2);
        assert!(initial.uploaded_bytes > 0);
        let repeat = gpu.sync(&device, Some(&tables), |buffer, offset, data| {
            queue.write_buffer(buffer, offset, data);
        });
        assert_eq!(
            repeat.uploaded_bytes, 0,
            "camera-only update must reuse GPU topology"
        );

        const STRIDE: usize = 84;
        let mut records = vec![0.0f32; 2 * STRIDE];
        for (i, &x) in [0.0f32, 30.0].iter().enumerate() {
            records[i * STRIDE + 60..i * STRIDE + 64].copy_from_slice(&[x, 0.0, -5.0, 0.5]);
        }
        records[76] = 1.0;
        records[STRIDE + 76] = 0.0;
        let floats_to_bytes = |data: &[f32]| {
            data.iter()
                .flat_map(|x| x.to_bits().to_ne_bytes())
                .collect::<Vec<_>>()
        };
        let scene = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("foliage test objects"),
            size: (records.len() * 4) as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&scene, 0, &floats_to_bytes(&records));
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("foliage cull readback"),
            size: (records.len() * 4) as u64,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        for (camera_x, eligible, expected) in [
            (0.0f32, [true, true], [1.0f32, -1.0]),
            (30.0, [true, true], [-1.0, 0.0]),
            (0.0, [false, true], [1.0, -1.0]),
        ] {
            let view = glam::Mat4::look_at_rh(
                glam::Vec3::new(camera_x, 0.0, 0.0),
                glam::Vec3::new(camera_x, 0.0, -1.0),
                glam::Vec3::Y,
            );
            let proj =
                glam::camera::rh::proj::directx::perspective(70.0f32.to_radians(), 1.0, 0.1, 100.0);
            let byte_count = gpu.prepare_gpu_cull(
                &device,
                &scene,
                proj * view,
                &records,
                STRIDE,
                &eligible,
                None,
                FoliageDensitySettings {
                    screen_height: 720.0,
                    start_radius_px: 4.0,
                    min_density: 0.25,
                    slew_per_frame: 0.08,
                },
                |buffer, offset, data| {
                    queue.write_buffer(buffer, offset, data);
                },
            );
            assert!(byte_count > 0);
            let mut encoder = device.create_command_encoder(&Default::default());
            gpu.encode(&mut encoder);
            encoder.copy_buffer_to_buffer(&scene, 0, &staging, 0, (records.len() * 4) as u64);
            queue.submit([encoder.finish()]);
            let slice = staging.slice(..);
            let (tx, rx) = std::sync::mpsc::channel();
            slice.map_async(MapMode::Read, move |r| tx.send(r).unwrap());
            device.poll(PollType::wait_indefinitely()).unwrap();
            rx.recv().unwrap().unwrap();
            let mapped = slice.get_mapped_range().unwrap();
            for (i, want) in expected.iter().enumerate() {
                let at = (i * STRIDE + 76) * 4;
                let got =
                    f32::from_bits(u32::from_ne_bytes(mapped[at..at + 4].try_into().unwrap()));
                assert_eq!(got, *want, "camera={camera_x}, slot={i}");
            }
            drop(mapped);
            staging.unmap();
        }
        // Stage 6: physical GPU test of density LOD over 128 stable IDs.
        // The camera is moved closer without changing the resident tables.
        // The retained subset must be deterministic and expand gradually,
        // never switching every blade simultaneously.
        const DENSITY_N: usize = 128;
        let mut dense_leaf = cluster(0.0, 0);
        dense_leaf.sphere = [0.0, 0.0, -70.0, 3.0];
        dense_leaf.aabb_min = [-3.0, -3.0, -73.0, 0.05]; // mean member radius
        dense_leaf.aabb_max = [3.0, 3.0, -67.0, 0.0];
        dense_leaf.children = [0, DENSITY_N as u32, 0, 0];
        let mut dense_parent = dense_leaf;
        dense_parent.children = [0, 1, 0, 0];
        let dense_tables = Arc::new(FoliageTables {
            instances: (0..DENSITY_N as u32)
                .map(|i| FoliageInstance {
                    object_slot: i,
                    species: 0,
                    stable_id: [i + 11, 0x5482_72cf],
                })
                .collect(),
            species: vec![FoliageSpecies::default()],
            leaves: vec![dense_leaf],
            parents: vec![dense_parent],
            regions: vec![FoliageRegion(dense_parent)],
        });
        let changed = gpu.sync(&device, Some(&dense_tables), |buffer, offset, data| {
            queue.write_buffer(buffer, offset, data);
        });
        assert_eq!(changed.counts.instances, DENSITY_N as u32);
        let unchanged = gpu.sync(&device, Some(&dense_tables), |buffer, offset, data| {
            queue.write_buffer(buffer, offset, data);
        });
        assert_eq!(
            unchanged.uploaded_bytes, 0,
            "camera-only update must reuse topology"
        );
        let mut dense_records = vec![0.0f32; DENSITY_N * STRIDE];
        for i in 0..DENSITY_N {
            let at = i * STRIDE;
            dense_records[at + 60..at + 64].copy_from_slice(&[0.0, 0.0, -70.0, 0.05]);
        }
        let dense_scene = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("foliage density test objects"),
            size: (dense_records.len() * 4) as u64,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // Stage 6 reads real Object.bounds; without this upload the zeroed
        // buffer correctly fails open and never enables density culling.
        queue.write_buffer(&dense_scene, 0, &floats_to_bytes(&dense_records));
        let dense_stage = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("foliage density test readback"),
            size: (dense_records.len() * 4) as u64,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let density_status_stage = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("foliage density inherited-status readback"),
            size: ((DENSITY_N + 3) * 4) as u64,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let density_settings = FoliageDensitySettings {
            screen_height: 720.0,
            start_radius_px: 4.0,
            min_density: 0.25,
            slew_per_frame: 0.08,
        };
        let eligibility = vec![true; DENSITY_N];
        let mut density_frame = |camera_z: f32, settings: FoliageDensitySettings| -> Vec<bool> {
            let view = glam::Mat4::look_at_rh(
                glam::Vec3::new(0.0, 0.0, camera_z),
                glam::Vec3::new(0.0, 0.0, camera_z - 1.0),
                glam::Vec3::Y,
            );
            let proj =
                glam::camera::rh::proj::directx::perspective(70.0f32.to_radians(), 1.0, 0.1, 100.0);
            let _prepared_bytes = gpu.prepare_gpu_cull(
                &device,
                &dense_scene,
                proj * view,
                &dense_records,
                STRIDE,
                &eligibility,
                None,
                settings,
                |buffer, offset, data| {
                    queue.write_buffer(buffer, offset, data);
                },
            );
            // An unchanged camera legitimately requires zero CPU uploads:
            // a persistent bind group and GPU Object database stay ready.
            assert!(
                gpu.gpu_cull_is_ready(),
                "GPU hierarchy culling must be prepared"
            );
            // Original records are the CPU-authoritative source of motion
            // flags, restored in the GPU pass before the early cull.
            let mut encoder = device.create_command_encoder(&Default::default());
            gpu.encode(&mut encoder);
            encoder.copy_buffer_to_buffer(
                &gpu.cull.as_ref().unwrap().status,
                0,
                &density_status_stage,
                0,
                ((DENSITY_N + 3) * 4) as u64,
            );
            encoder.copy_buffer_to_buffer(
                &dense_scene,
                0,
                &dense_stage,
                0,
                (dense_records.len() * 4) as u64,
            );
            queue.submit([encoder.finish()]);
            let slice = dense_stage.slice(..);
            let (tx, rx) = std::sync::mpsc::channel();
            slice.map_async(MapMode::Read, move |r| tx.send(r).unwrap());
            device.poll(PollType::wait_indefinitely()).unwrap();
            rx.recv().unwrap().unwrap();
            let mapped = slice.get_mapped_range().unwrap();
            let visible = (0..DENSITY_N)
                .map(|i| {
                    let at = (i * STRIDE + 76) * 4;
                    let marker =
                        f32::from_bits(u32::from_ne_bytes(mapped[at..at + 4].try_into().unwrap()));
                    assert!(marker == 0.0 || marker == -1.0);
                    marker == 0.0
                })
                .collect::<Vec<_>>();
            drop(mapped);
            dense_stage.unmap();
            let status_slice = density_status_stage.slice(..);
            let (stx, srx) = std::sync::mpsc::channel();
            status_slice.map_async(MapMode::Read, move |r| stx.send(r).unwrap());
            device.poll(PollType::wait_indefinitely()).unwrap();
            srx.recv().unwrap().unwrap();
            let statuses = status_slice.get_mapped_range().unwrap();
            let word =
                |i: usize| u32::from_ne_bytes(statuses[i * 4..i * 4 + 4].try_into().unwrap());
            assert_eq!(word(0) & 3u32, 2u32, "region is fully in frustum");
            assert_eq!(word(1) & 3u32, 2u32, "parent is fully in frustum");
            assert_eq!(word(2) & 3u32, 2u32, "leaf is fully in frustum");
            assert_ne!(word(DENSITY_N + 2), 0, "density state initialized");
            assert_eq!(
                word(2) >> 2,
                word(DENSITY_N + 2),
                "leaf density inheritance"
            );
            drop(statuses);
            density_status_stage.unmap();
            visible
        };
        let far = density_frame(0.0, density_settings);
        let far_count = far.iter().filter(|&&v| v).count();
        assert!(
            (10..=55).contains(&far_count),
            "far density: {far_count}/128"
        );
        assert_eq!(
            far,
            density_frame(0.0, density_settings),
            "static density must be stable"
        );
        let mut near_count = far_count;
        for _ in 0..18 {
            let near = density_frame(-60.0, density_settings);
            let next = near.iter().filter(|&&v| v).count();
            assert!(
                next >= near_count,
                "approach must retain a nested stable subset"
            );
            assert!(
                next - near_count <= 25,
                "density transition must not pop a whole cluster"
            );
            near_count = next;
        }
        assert!(
            near_count > far_count,
            "approach must retain more instances: far={far_count} near={near_count}"
        );
        // Opt-out must preserve *all* instances, not one random subset.
        let no_density = FoliageDensitySettings {
            min_density: 1.0,
            ..density_settings
        };
        let all = density_frame(0.0, no_density);
        assert!(
            all.iter().all(|&visible| visible),
            "density LOD off must retain every blade"
        );

        assert!(block_on(scope.pop()).is_none(), "GPU culling validation");
    }
}
