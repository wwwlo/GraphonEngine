//! Native ray queries consume the same deformed vertices and material arena
//! as software rays. The original primitive map is independent of Morton order.
use super::{Geometry, HardwareInstance, FEATURE};
use crate::raytracing::{BlasAllocation, RaySceneCache, INSTANCE_SLOTS, MAGIC, VERTEX_SLOTS};
use std::collections::HashMap;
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
    start: u32,
    count: u32,
}

struct Section {
    source: VertexSource,
    indices: Vec<u32>,
}

struct BuildPlan {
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
    let allocations: HashMap<_, _> = scene.blases.values().map(|b| (b.root, b)).collect();
    for i in 0..count {
        let start = i.checked_mul(INSTANCE_SLOTS)?;
        let record = scene.tail.get(start..start.checked_add(INSTANCE_SLOTS)?)?;
        let info = record[4].map(f32::to_bits);
        let flags = record[9].map(f32::to_bits);
        let blas = *allocations.get(&info[0])?;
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
                source: VertexSource {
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
        sections,
        instances,
        map,
    })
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
            flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE,
            update_mode: wgpu::AccelerationStructureUpdateMode::Build,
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
    geometries: Vec<Geometry>,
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
        device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("native RT primitive and material map"),
            contents: &bytes,
            usage: wgpu::BufferUsages::STORAGE,
        })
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
            .min(crate::snapshot::MAX_INSTANCES as u32);
        let tlas = device.create_tlas(&wgpu::CreateTlasDescriptor {
            label: Some("live native RT TLAS"),
            max_instances,
            flags: wgpu::AccelerationStructureFlags::PREFER_FAST_TRACE,
            update_mode: wgpu::AccelerationStructureUpdateMode::Build,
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
            geometries: Vec::new(),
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
        self.initialized = false;
    }

    fn disable(&mut self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder) {
        self.map = Self::map_buffer(device, &[[0; 4]]);
        self.group = Self::bind(device, &self.layout, &self.tlas, &self.map);
        // Replace a previously populated TLAS, not just its shader map.
        // Otherwise disabling native RT keeps the old BLAS allocations alive.
        if !self.initialized || self.active_instances != 0 {
            let size = self.tlas.get().len();
            let slots = self.tlas.get_mut_slice(0..size).expect("TLAS capacity");
            slots.fill(None);
            let transform: [f32; 12] = glam::Mat4::IDENTITY.transpose().to_cols_array()[..12]
                .try_into()
                .unwrap();
            slots[0] = Some(wgpu::TlasInstance::new(&self.dummy.blas, transform, 0, 0));
            encoder.build_acceleration_structures([&self.dummy.build_entry()], [&self.tlas]);
            self.initialized = true;
        }
        self.geometries.clear();
        self.active_instances = 0;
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

    /// The caller orders this after software deformation/tessellation and
    /// before the main trace passes. Unsupported/oversized scenes keep the
    /// complete software path rather than tracing a partial native scene.
    pub(crate) fn rebuild(
        &mut self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        arena: &wgpu::Buffer,
        scene: Option<(&RaySceneCache, u32)>,
    ) {
        let Some((cache, base)) = scene else {
            self.disable(device, encoder);
            return;
        };
        let Some(plan) = plan(cache, &device.limits()) else {
            self.disable(device, encoder);
            return;
        };
        if plan.instances.len() > self.tlas.get().len() {
            self.disable(device, encoder);
            return;
        }
        let mut vertex_buffers = HashMap::<u32, wgpu::Buffer>::new();
        let mut geometries = Vec::with_capacity(plan.sections.len());
        for section in &plan.sections {
            let source = section.source;
            let vertices = vertex_buffers.entry(source.start).or_insert_with(|| {
                let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("native RT posed vertices"),
                    size: u64::from(source.count) * 16,
                    usage: wgpu::BufferUsages::BLAS_INPUT | wgpu::BufferUsages::STORAGE,
                    mapped_at_creation: false,
                });
                self.transfer(device, encoder, arena, &buffer, base, source);
                buffer
            });
            geometries.push(live_geometry(device, vertices.clone(), section));
        }
        let values: Vec<_> = plan
            .instances
            .iter()
            .map(|inst| {
                let mat = inst.model.transpose().to_cols_array();
                let transform = mat[..12].try_into().expect("affine rows");
                wgpu::TlasInstance::new(
                    &geometries[inst.mesh].blas,
                    transform,
                    inst.custom_index,
                    inst.mask,
                )
            })
            .collect();
        let size = self.tlas.get().len();
        for (i, dst) in self
            .tlas
            .get_mut_slice(0..size)
            .expect("TLAS capacity")
            .iter_mut()
            .enumerate()
        {
            *dst = values.get(i).cloned();
        }
        let entries = geometries
            .iter()
            .map(Geometry::build_entry)
            .collect::<Vec<_>>();
        encoder.build_acceleration_structures(&entries, [&self.tlas]);
        self.geometries = geometries;
        self.active_instances = plan.instances.len();
        self.map = Self::map_buffer(device, &plan.map);
        self.group = Self::bind(device, &self.layout, &self.tlas, &self.map);
        self.initialized = true;
    }
}
