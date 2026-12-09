//! Native ray queries consume the same deformed vertices and material arena
//! as software rays. The original primitive map is independent of Morton order.
use super::{Geometry, HardwareInstance, FEATURE};
use crate::raytracing::{
    BlasAllocation, BlasKey, RaySceneCache, INSTANCE_SLOTS, MAGIC, VERTEX_SLOTS,
};
use std::collections::{HashMap, HashSet};
use wgpu::util::DeviceExt;

pub(crate) fn available(device: &wgpu::Device) -> bool {
    device.features().contains(FEATURE)
        && device.limits().max_tlas_instance_count > 0
        && device.limits().max_blas_primitive_count >= 2
}

pub(crate) fn trace_layouts<'a>(
    frame: &'a wgpu::BindGroupLayout,
    trace: &'a wgpu::BindGroupLayout,
    native: Option<&'a wgpu::BindGroupLayout>,
) -> Vec<Option<&'a wgpu::BindGroupLayout>> {
    let mut layouts = vec![Some(frame), Some(trace)];
    if let Some(native) = native {
        layouts.push(Some(native));
    }
    layouts
}

#[derive(Clone, Copy)]
struct VertexSource {
    key: BlasKey,
    generation: u64,
    tessellated: bool,
    start: u32,
    count: u32,
}

type SectionKey = (BlasKey, u32, u32);

struct CachedVertices {
    generation: u64,
    count: u32,
    buffer: wgpu::Buffer,
}

struct CachedSection {
    indices: Vec<u32>,
    geometry: Geometry,
}

#[derive(Clone, PartialEq)]
struct InstanceKey {
    section: SectionKey,
    transform: [u32; 12],
    mask: u8,
}

/// Per-preparation native RT work (not software BVH or GPU elapsed time).
#[derive(Clone, Copy, Debug, Default)]
pub struct NativeRtStats {
    pub blas_created: u32,
    pub blas_rebuilt: u32,
    pub blas_reused: u32,
    pub blas_retired: u32,
    pub vertex_transfers: u32,
    pub vertex_bytes: u64,
    pub tlas_builds: u32,
    pub map_upload_bytes: u64,
    pub map_reallocations: u32,
    pub plans_rebuilt: u32,
    pub cached_blas: u32,
    pub cached_vertex_buffers: u32,
}

struct Section {
    key: SectionKey,
    source: VertexSource,
    indices: Vec<u32>,
}

struct BuildPlan {
    instance_base: u32,
    sections: Vec<Section>,
    instances: Vec<HardwareInstance>,
    map: Vec<[u32; 4]>,
}

fn original_triangle_map(scene: &RaySceneCache, blas: &BlasAllocation) -> Option<Vec<[u32; 4]>> {
    let first = blas
        .start
        .checked_add(blas.vertices.checked_mul(VERTEX_SLOTS as usize)?)?;
    let records = scene
        .geometry
        .get(first..first.checked_add(blas.triangles)?)?;
    let mut map = vec![[0u32; 4]; records.len()];
    for record in records {
        let tri = record.map(f32::to_bits);
        let dst = map.get_mut(tri[3] as usize)?;
        if dst[0] != 0 {
            return None;
        }
        for &slot in &tri[..3] {
            let offset = (slot as usize).checked_sub(blas.start)?;
            if offset % VERTEX_SLOTS as usize != 0
                || offset / VERTEX_SLOTS as usize >= blas.vertices
            {
                return None;
            }
        }
        *dst = tri;
    }
    if map.iter().any(|tri| tri[0] == 0) {
        return None;
    }
    Some(map)
}

fn plan(scene: &RaySceneCache, limits: &wgpu::Limits) -> Option<BuildPlan> {
    let count = scene.header[3].to_bits() as usize;
    if scene.header[0].to_bits() != MAGIC
        || count == 0
        || count > limits.max_tlas_instance_count as usize
        || count > 0xffffff
    {
        return None;
    }
    let instance_base = u32::try_from(scene.geometry.len()).ok()?;
    let max_bytes = u64::from(limits.max_storage_buffer_binding_size).min(limits.max_buffer_size);
    let mut map = vec![[0u32; 4]; 1 + count];
    let mut maps = HashMap::<u32, usize>::new();
    let mut sections = Vec::new();
    let mut section_indices = HashMap::<(u32, u32, u32), usize>::new();
    let mut instances = Vec::with_capacity(count);
    let allocations: HashMap<_, _> = scene
        .blases
        .iter()
        .map(|(key, b)| (b.root, (*key, b)))
        .collect();
    for i in 0..count {
        let start = i.checked_mul(INSTANCE_SLOTS)?;
        let record = scene.tail.get(start..start.checked_add(INSTANCE_SLOTS)?)?;
        let info = record[4].map(f32::to_bits);
        let flags = record[9].map(f32::to_bits);
        let (key, blas) = *allocations.get(&info[0])?;
        let primitive_count = info[2].checked_sub(info[1])?;
        if primitive_count == 0
            || info[2] as usize > blas.triangles
            || primitive_count > limits.max_blas_primitive_count
            || blas.vertices as u64 * 16 > max_bytes
        {
            return None;
        }
        let map_start = if let Some(&offset) = maps.get(&blas.root) {
            offset
        } else {
            if (map.len() as u64 + blas.triangles as u64) * 16 > max_bytes {
                return None;
            }
            let offset = map.len();
            map.extend(original_triangle_map(scene, blas)?);
            maps.insert(blas.root, offset);
            offset
        };
        let section_key = (blas.root, info[1], info[2]);
        let mesh = if let Some(&section) = section_indices.get(&section_key) {
            section
        } else {
            let first = map_start + info[1] as usize;
            let end = first + primitive_count as usize;
            let indices = map
                .get(first..end)?
                .iter()
                .flat_map(|tri| {
                    tri[..3]
                        .iter()
                        .map(|slot| (*slot - blas.start as u32) / VERTEX_SLOTS)
                })
                .collect::<Vec<_>>();
            if indices.len() > u32::MAX as usize
                || indices.len() as u64 * 4 > limits.max_buffer_size
            {
                return None;
            }
            let section = sections.len();
            sections.push(Section {
                key: (key, info[1], info[2]),
                source: VertexSource {
                    key,
                    generation: blas.generation,
                    tessellated: key.1 == 0
                        && key.2.is_none()
                        && (scene.tess_specs.contains_key(&key.0)
                            || scene.deformable_meshes.contains(&key.0)),
                    start: u32::try_from(blas.start).ok()?,
                    count: u32::try_from(blas.vertices).ok()?,
                },
                indices,
            });
            section_indices.insert(section_key, section);
            section
        };
        let inv = glam::Mat4::from_cols_array_2d(&[record[0], record[1], record[2], record[3]]);
        let model = inv.inverse();
        if !model.is_finite() || model.determinant().abs() <= 1e-20 {
            return None;
        }
        let mask = 1 | (((flags[1] & 1) as u8) << 1);
        instances.push(HardwareInstance {
            mesh,
            model,
            custom_index: i as u32,
            mask,
        });
        map[1 + i] = [
            instance_base.checked_add(u32::try_from(start).ok()?)?,
            u32::try_from(map_start + info[1] as usize).ok()?,
            primitive_count,
            0,
        ];
    }
    map[0] = [1, count as u32, u32::try_from(map.len()).ok()?, 0];
    Some(BuildPlan {
        instance_base,
        sections,
        instances,
        map,
    })
}

// The map and index arrays only depend on arena layout and source topology.
// A transform/material-only update can refresh the small instance table
// without walking every triangle on the CPU again.
fn refresh_instances(plan: &mut BuildPlan, scene: &RaySceneCache) -> bool {
    if scene.header[0].to_bits() != MAGIC
        || scene.header[3].to_bits() as usize != plan.instances.len()
        || scene.geometry.len() != plan.instance_base as usize
    {
        return false;
    }
    for (i, inst) in plan.instances.iter_mut().enumerate() {
        let section = &plan.sections[inst.mesh];
        let source = section.source;
        let Some(blas) = scene.blases.get(&source.key) else {
            return false;
        };
        let start = i * INSTANCE_SLOTS;
        let Some(record) = scene.tail.get(start..start + INSTANCE_SLOTS) else {
            return false;
        };
        let info = record[4].map(f32::to_bits);
        if blas.root != info[0]
            || (info[1], info[2]) != (section.key.1, section.key.2)
            || blas.start != source.start as usize
            || blas.vertices != source.count as usize
            || blas.generation != source.generation
        {
            return false;
        }
        let inverse = glam::Mat4::from_cols_array_2d(&[record[0], record[1], record[2], record[3]]);
        let model = inverse.inverse();
        if !model.is_finite() || model.determinant().abs() <= 1e-20 {
            return false;
        }
        inst.model = model;
        inst.mask = 1 | (((record[9][1].to_bits() & 1) as u8) << 1);
    }
    true
}

fn live_geometry(device: &wgpu::Device, vertices: wgpu::Buffer, section: &Section) -> Geometry {
    let index_bytes: Vec<u8> = section
        .indices
        .iter()
        .flat_map(|i| i.to_ne_bytes())
        .collect();
    let indices = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("native RT section indices"),
        contents: &index_bytes,
        usage: wgpu::BufferUsages::BLAS_INPUT,
    });
    let size = wgpu::BlasTriangleGeometrySizeDescriptor {
        vertex_format: wgpu::VertexFormat::Float32x3,
        vertex_count: section.source.count,
        index_format: Some(wgpu::IndexFormat::Uint32),
        index_count: Some(section.indices.len() as u32),
        // Every hit is a candidate; the shared material evaluator decides
        // alpha/hashed visibility before confirmation.
        flags: wgpu::AccelerationStructureGeometryFlags::empty(),
    };
    let blas = device.create_blas(
        &wgpu::CreateBlasDescriptor {
            label: Some("native RT section BLAS"),
            flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE
                | wgpu::AccelerationStructureFlags::ALLOW_UPDATE,
            update_mode: wgpu::AccelerationStructureUpdateMode::PreferUpdate,
        },
        wgpu::BlasGeometrySizeDescriptors::Triangles {
            descriptors: vec![size.clone()],
        },
    );
    Geometry {
        blas,
        vertices,
        indices,
        size,
        vertex_stride: 16,
    }
}

pub(crate) struct LiveHardwareScene {
    pub(crate) layout: wgpu::BindGroupLayout,
    pub(crate) group: wgpu::BindGroup,
    tlas: wgpu::Tlas,
    map: wgpu::Buffer,
    geometries: HashMap<SectionKey, CachedSection>,
    vertices: HashMap<BlasKey, CachedVertices>,
    instance_keys: Vec<InstanceKey>,
    map_contents: Vec<[u32; 4]>,
    plan: Option<BuildPlan>,
    dummy: Geometry,
    copy: wgpu::ComputePipeline,
    initialized: bool,
    active_instances: usize,
}

impl LiveHardwareScene {
    pub(crate) fn layout(device: &wgpu::Device) -> Option<wgpu::BindGroupLayout> {
        available(device).then(|| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("native RT queries"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT | wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::AccelerationStructure {
                            vertex_return: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT | wgpu::ShaderStages::COMPUTE,
                        ty: wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Storage { read_only: true },
                            has_dynamic_offset: false,
                            min_binding_size: wgpu::BufferSize::new(16),
                        },
                        count: None,
                    },
                ],
            })
        })
    }

    fn map_buffer(device: &wgpu::Device, map: &[[u32; 4]]) -> wgpu::Buffer {
        let bytes: Vec<u8> = map.iter().flatten().flat_map(|x| x.to_ne_bytes()).collect();
        let buffer = graphon_gfx::create_buffer_with_sharing(
            device,
            &wgpu::BufferDescriptor {
                label: Some("native RT primitive and material map"),
                size: bytes.len() as u64,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: true,
            },
            graphon_gfx::device_has_async_compute(device),
        );
        buffer
            .slice(..)
            .get_mapped_range_mut()
            .expect("mapped native RT map")
            .copy_from_slice(&bytes);
        buffer.unmap();
        buffer
    }

    fn bind(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        tlas: &wgpu::Tlas,
        map: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("native RT queries"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: tlas.as_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: map.as_entire_binding(),
                },
            ],
        })
    }

    pub(crate) fn new(device: &wgpu::Device, layout: wgpu::BindGroupLayout) -> Self {
        let max_instances = device
            .limits()
            .max_tlas_instance_count
            .min(crate::snapshot::INITIAL_INSTANCE_CAPACITY as u32);
        let tlas = device.create_tlas(&wgpu::CreateTlasDescriptor {
            label: Some("live native RT TLAS"),
            max_instances,
            flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE
                | wgpu::AccelerationStructureFlags::ALLOW_UPDATE,
            update_mode: wgpu::AccelerationStructureUpdateMode::PreferUpdate,
        });
        let dummy =
            Geometry::new(device, &crate::mesh::plane()).expect("native RT fallback triangle");
        let map = Self::map_buffer(device, &[[0; 4]]);
        let group = Self::bind(device, &layout, &tlas, &map);
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("native RT vertex transfer"),
            source: wgpu::ShaderSource::Wgsl(
                include_str!("../../../../../shaders/triangle_hardware_transfer.wgsl").into(),
            ),
        });
        let copy = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("native RT vertex transfer"),
            layout: None,
            module: &module,
            entry_point: Some("copy_positions"),
            compilation_options: Default::default(),
            cache: None,
        });
        Self {
            layout,
            group,
            tlas,
            map,
            geometries: HashMap::new(),
            vertices: HashMap::new(),
            instance_keys: Vec::new(),
            map_contents: vec![[0; 4]],
            plan: None,
            dummy,
            copy,
            initialized: false,
            active_instances: 0,
        }
    }

    pub(crate) fn initialized(&self) -> bool {
        self.initialized
    }
    pub(crate) fn active_instances(&self) -> usize {
        if self.initialized {
            self.active_instances
        } else {
            0
        }
    }

    pub(crate) fn invalidate(&mut self) {
        // A discarded command buffer may contain the only initial build or
        // vertex upload. Never trust cached GPU contents after abort.
        self.initialized = false;
        self.geometries.clear();
        self.vertices.clear();
        self.instance_keys.clear();
        self.map_contents.clear();
        self.plan = None;
    }

    pub(crate) fn idle_stats(&self) -> NativeRtStats {
        NativeRtStats {
            cached_blas: self.geometries.len() as u32,
            cached_vertex_buffers: self.vertices.len() as u32,
            ..Default::default()
        }
    }

    fn update_map(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        map: &[[u32; 4]],
        stats: &mut NativeRtStats,
    ) {
        if self.map_contents == map {
            return;
        }
        let bytes: Vec<u8> = map.iter().flatten().flat_map(|x| x.to_ne_bytes()).collect();
        let size = bytes.len() as u64;
        if size > self.map.size() {
            let limit = u64::from(device.limits().max_storage_buffer_binding_size)
                .min(device.limits().max_buffer_size);
            let capacity = size.next_power_of_two().min(limit);
            self.map = graphon_gfx::create_buffer_with_sharing(
                device,
                &wgpu::BufferDescriptor {
                    label: Some("persistent native RT map"),
                    size: capacity,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                },
                graphon_gfx::device_has_async_compute(device),
            );
            self.group = Self::bind(device, &self.layout, &self.tlas, &self.map);
            stats.map_reallocations += 1;
        }
        let staging = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("native RT map upload"),
            contents: &bytes,
            usage: wgpu::BufferUsages::COPY_SRC,
        });
        encoder.copy_buffer_to_buffer(&staging, 0, &self.map, 0, size);
        stats.map_upload_bytes += size;
        self.map_contents = map.to_vec();
    }

    fn disable(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
    ) -> NativeRtStats {
        let mut stats = NativeRtStats {
            blas_retired: self.geometries.len() as u32,
            ..Default::default()
        };
        self.update_map(device, encoder, &[[0; 4]], &mut stats);
        // Replace a previously populated TLAS, not just its shader map.
        // Otherwise disabling native RT keeps the old BLAS allocations alive.
        if !self.initialized || self.active_instances != 0 {
            let size = self.active_instances.max(1);
            let slots = self.tlas.get_mut_slice(0..size).expect("TLAS capacity");
            slots.fill(None);
            let transform: [f32; 12] = glam::Mat4::IDENTITY.transpose().to_cols_array()[..12]
                .try_into()
                .unwrap();
            slots[0] = Some(wgpu::TlasInstance::new(&self.dummy.blas, transform, 0, 0));
            encoder.build_acceleration_structures([&self.dummy.build_entry()], [&self.tlas]);
            self.initialized = true;
            stats.tlas_builds += 1;
        }
        self.geometries.clear();
        self.vertices.clear();
        self.instance_keys.clear();
        self.plan = None;
        self.active_instances = 0;
        stats
    }

    fn transfer(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        arena: &wgpu::Buffer,
        dest: &wgpu::Buffer,
        base: u32,
        source: VertexSource,
    ) {
        let values = [base, source.start, source.count, 0];
        let bytes: Vec<u8> = values.iter().flat_map(|x| x.to_ne_bytes()).collect();
        let params = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("native RT vertex transfer params"),
            contents: &bytes,
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("native RT vertex transfer"),
            layout: &self.copy.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: arena.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: dest.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: params.as_entire_binding(),
                },
            ],
        });
        let groups = source.count.div_ceil(64);
        let x = groups.min(device.limits().max_compute_workgroups_per_dimension);
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("native RT vertex transfer"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&self.copy);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(x, groups.div_ceil(x), 1);
    }

    /// Order after software deformation and before trace. The vendored wgpu
    /// refits compatible BLAS/TLAS allocations and rebuilds on topology changes.
    pub(crate) fn update(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        arena: &wgpu::Buffer,
        scene: Option<(&RaySceneCache, u32)>,
    ) -> NativeRtStats {
        let Some((cache, base)) = scene else {
            return self.disable(device, encoder);
        };
        let mut stats = NativeRtStats::default();
        let mut previous = self.plan.take();
        let plan = if previous
            .as_mut()
            .is_some_and(|p| refresh_instances(p, cache))
        {
            previous.unwrap()
        } else {
            let Some(plan) = plan(cache, &device.limits()) else {
                return self.disable(device, encoder);
            };
            stats.plans_rebuilt = 1;
            plan
        };
        if plan.instances.len() > self.tlas.get().len() {
            let device_max = device.limits().max_tlas_instance_count as usize;
            if plan.instances.len() > device_max {
                return self.disable(device, encoder);
            }
            let capacity = plan.instances.len().next_power_of_two().min(device_max);
            self.tlas = device.create_tlas(&wgpu::CreateTlasDescriptor {
                label: Some("live native RT TLAS"),
                max_instances: capacity as u32,
                flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE
                    | wgpu::AccelerationStructureFlags::ALLOW_UPDATE,
                update_mode: wgpu::AccelerationStructureUpdateMode::PreferUpdate,
            });
            self.group = Self::bind(device, &self.layout, &self.tlas, &self.map);
            self.initialized = false;
            self.instance_keys.clear();
        }

        let mut active_sources = HashSet::new();
        let mut dirty_sources = HashSet::new();
        let mut replaced_sources = HashSet::new();
        for section in &plan.sections {
            let source = section.source;
            if !active_sources.insert(source.key) {
                continue;
            }
            let needs_buffer = self
                .vertices
                .get(&source.key)
                .is_none_or(|v| v.count != source.count);
            if needs_buffer {
                let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("persistent native RT posed vertices"),
                    size: u64::from(source.count) * 16,
                    usage: wgpu::BufferUsages::BLAS_INPUT | wgpu::BufferUsages::STORAGE,
                    mapped_at_creation: false,
                });
                self.vertices.insert(
                    source.key,
                    CachedVertices {
                        generation: source.generation,
                        count: source.count,
                        buffer,
                    },
                );
                replaced_sources.insert(source.key);
            }
            let vertices = &self.vertices[&source.key];
            if needs_buffer || vertices.generation != source.generation || source.tessellated {
                self.transfer(device, encoder, arena, &vertices.buffer, base, source);
                self.vertices.get_mut(&source.key).unwrap().generation = source.generation;
                dirty_sources.insert(source.key);
                stats.vertex_transfers += 1;
                stats.vertex_bytes += u64::from(source.count) * 16;
            }
        }

        let mut active_sections = HashSet::new();
        let mut dirty_sections = Vec::new();
        for section in &plan.sections {
            active_sections.insert(section.key);
            let recreate = replaced_sources.contains(&section.source.key)
                || self
                    .geometries
                    .get(&section.key)
                    .is_none_or(|old| old.indices != section.indices);
            if recreate {
                let geometry = live_geometry(
                    device,
                    self.vertices[&section.source.key].buffer.clone(),
                    section,
                );
                let old = self.geometries.insert(
                    section.key,
                    CachedSection {
                        indices: section.indices.clone(),
                        geometry,
                    },
                );
                stats.blas_retired += u32::from(old.is_some());
                stats.blas_created += 1;
                dirty_sections.push(section.key);
            } else if dirty_sources.contains(&section.source.key) {
                dirty_sections.push(section.key);
                stats.blas_rebuilt += 1;
            } else {
                stats.blas_reused += 1;
            }
        }

        let keys: Vec<_> = plan
            .instances
            .iter()
            .map(|inst| {
                let mat = inst.model.transpose().to_cols_array();
                InstanceKey {
                    section: plan.sections[inst.mesh].key,
                    transform: std::array::from_fn(|i| mat[i].to_bits()),
                    mask: inst.mask,
                }
            })
            .collect();
        let tlas_dirty =
            !self.initialized || keys != self.instance_keys || !dirty_sections.is_empty();
        if tlas_dirty {
            let size = self.active_instances.max(keys.len()).max(1);
            let slots = self.tlas.get_mut_slice(0..size).expect("TLAS capacity");
            for (i, dst) in slots.iter_mut().enumerate() {
                *dst = keys.get(i).map(|key| {
                    wgpu::TlasInstance::new(
                        &self.geometries[&key.section].geometry.blas,
                        key.transform.map(f32::from_bits),
                        i as u32,
                        key.mask,
                    )
                });
            }
            let entries: Vec<_> = dirty_sections
                .iter()
                .map(|key| self.geometries[key].geometry.build_entry())
                .collect();
            encoder.build_acceleration_structures(&entries, [&self.tlas]);
            stats.tlas_builds += 1;
        }
        // wgpu command buffers/TLAS retain references until GPU completion.
        // Do not call destroy() on resources referenced by an earlier frame.
        let old_count = self.geometries.len();
        self.geometries
            .retain(|key, _| active_sections.contains(key));
        stats.blas_retired += (old_count - self.geometries.len()) as u32;
        self.vertices.retain(|key, _| active_sources.contains(key));
        self.active_instances = keys.len();
        self.instance_keys = keys;
        if stats.plans_rebuilt != 0 {
            self.update_map(device, encoder, &plan.map, &mut stats);
        }
        self.plan = Some(plan);
        self.initialized = true;
        stats.cached_blas = self.geometries.len() as u32;
        stats.cached_vertex_buffers = self.vertices.len() as u32;
        stats
    }
}
